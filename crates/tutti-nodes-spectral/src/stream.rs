//! The processor of a node over a streaming spectral processor of `tutti-dsp`: the block, the
//! controls, the non-finite input, the ring-out and the idle report.

use tutti_buffers::{ChannelCount, Float, Planes, PlanesMut};
use tutti_graph_controls::Grid;
use tutti_graph_node::{AudioInput, AudioInputs, AudioOutput, Io, Processor};

/// The step of the control grid, in frames: the controls are read at every frame that is a
/// multiple of it, counted from frame 0 of the graph's outputs.
pub(crate) const GRID: usize = 16;

/// A spectral processor that gives `n` frames out for `n` frames in, its latency ahead of the
/// stream.
pub(crate) trait Engine<F: Float>: Send + 'static {
    /// Starts a new stream from silence: its first frame is the next one given.
    fn restart(&mut self);

    /// Reads the controls, at `at` (the inputs and a frame of the block) or, with `None`, from the
    /// cells alone, and moves the dsp to them if they changed. The dsp takes a change at its next
    /// analysis frame.
    fn aim(&mut self, _at: Option<(&AudioInputs<'_, '_, F>, usize)>) {}

    /// Whether every control input is silent in this block.
    fn is_silent(&self, _inputs: &AudioInputs<'_, '_, F>) -> bool {
        true
    }

    /// Fills `output` from as many frames of `input`. The channels of each are those of the node's
    /// ports, one port after the other.
    fn process(&mut self, input: Planes<'_, F>, output: PlanesMut<'_, F>);
}

/// The ports of a streaming node and the run of its engine over a block.
///
/// The engine runs from the first nonzero input to `ring` frames after the last one; outside that
/// the outputs are zeros and the node reports idle. The next nonzero input restarts the engine, so
/// the output is the same bits whatever the renderer's blocks are and whether or not it skipped.
pub(crate) struct Streamed<F: Float, E> {
    engine: E,
    inputs: Vec<(AudioInput, usize)>,
    outputs: Vec<(AudioOutput, usize)>,
    in_width: ChannelCount,
    out_width: ChannelCount,
    /// The inputs with their non-finite samples zeroed, a plane of the block for each channel.
    clean: Vec<F>,
    /// The engine's output, laid out as `clean`.
    wet: Vec<F>,
    /// The frames after the last nonzero input that the output can sound for.
    ring: u64,
    /// The graph frame of the last nonzero input.
    last_sound: u64,
    /// Whether the output has ended since the last nonzero input, so the engine is not run.
    resting: bool,
    /// Whether the node has been called.
    started: bool,
}

impl<F: Float, E: Engine<F>> Streamed<F, E> {
    /// A processor of `engine` over `inputs` and `outputs`, each port with its channels.
    ///
    /// `None` when a side has more channels than a [`ChannelCount`] counts.
    pub(crate) fn new(
        engine: E,
        inputs: Vec<(AudioInput, usize)>,
        outputs: Vec<(AudioOutput, usize)>,
        ring: u64,
        max_block: usize,
    ) -> Option<Self> {
        let width = |ports: usize| ChannelCount::try_from(ports).ok();
        let in_channels = inputs.iter().map(|(_, channels)| channels).sum();
        let out_channels = outputs.iter().map(|(_, channels)| channels).sum();
        Some(Self {
            engine,
            inputs,
            outputs,
            in_width: width(in_channels)?,
            out_width: width(out_channels)?,
            clean: vec![F::ZERO; in_channels * max_block],
            wet: vec![F::ZERO; out_channels * max_block],
            ring,
            last_sound: 0,
            resting: true,
            started: false,
        })
    }

    /// Runs the engine over the frames `run` of a block of `frames` frames.
    fn play(&mut self, frames: usize, run: core::ops::Range<usize>) {
        if run.is_empty() {
            return;
        }
        let (taken, given) = (
            self.in_width.count() * frames,
            self.out_width.count() * frames,
        );
        let (Ok(clean), Ok(mut wet)) = (
            Planes::new(&self.clean[..taken], self.in_width),
            PlanesMut::new(&mut self.wet[..given], self.out_width),
        ) else {
            return;
        };
        self.engine
            .process(clean.slice(run.clone()), wet.slice_mut(run));
    }
}

impl<F: Float, E: Engine<F>> Processor<F> for Streamed<F, E> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, block) = (io.output_frame(), io.block_frames());
        let frames = block.get();
        // A node first called past frame 0 takes its cells before its first grid point.
        if !self.started && first.get() > 0 {
            self.engine.aim(None);
        }
        self.started = true;
        let mut quiet;
        {
            let (inputs, _) = io.audio();
            quiet = self.engine.is_silent(&inputs);
            let mut at = 0;
            for &(port, channels) in &self.inputs {
                quiet &= inputs.is_silent(port);
                let planes = inputs.get(port);
                for c in 0..channels {
                    for (to, &x) in self.clean[at..][..frames].iter_mut().zip(planes.plane(c)) {
                        *to = if x.is_finite() { x } else { F::ZERO };
                    }
                    at += frames;
                }
            }
            self.wet[..self.out_width.count() * frames].fill(F::ZERO);
            for cell in Grid::new(GRID).cells(first, block) {
                if cell.on_grid {
                    self.engine.aim(Some((&inputs, cell.range.start)));
                }
                let mut from = cell.range.start;
                for i in cell.range.clone() {
                    let frame = first.get() + i as u64;
                    if (0..self.in_width.count()).any(|c| self.clean[c * frames + i] != F::ZERO) {
                        if self.resting {
                            self.engine.restart();
                            self.resting = false;
                            from = i;
                        }
                        self.last_sound = frame;
                    } else if !self.resting && frame - self.last_sound > self.ring {
                        self.play(frames, from..i);
                        self.resting = true;
                    }
                }
                if !self.resting {
                    self.play(frames, from..cell.range.end);
                }
            }
        }
        {
            let (_, mut outputs) = io.audio();
            let mut at = 0;
            for &(port, channels) in &self.outputs {
                let mut planes = outputs.get_mut(port);
                for c in 0..channels {
                    planes
                        .plane_mut(c)
                        .copy_from_slice(&self.wet[at..][..frames]);
                    at += frames;
                }
            }
        }
        if quiet && self.resting {
            // A node that is skipped holds the design of its cells, not of an input that has gone
            // silent.
            self.engine.aim(None);
            io.report_idle();
        }
    }
}

/// The frames after the last nonzero input that a stream of `latency` and `tail` can sound for.
pub(crate) fn ring(latency: tutti_units::Latency, tail: tutti_units::Tail) -> u64 {
    let tail = match tail {
        tutti_units::Tail::Finite(frames) => frames.get(),
        // The dsp's spectral processors state a window less one frame.
        _ => 0,
    };
    (latency.get().get() + tail) as u64
}
