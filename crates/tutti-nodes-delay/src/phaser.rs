//! The phaser: a chain of all-pass sections whose break frequency an oscillator sweeps.

use crate::GRID;
use core::marker::PhantomData;
use core::num::NonZeroUsize;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_time_varying_delay::{
    Phaser as Design, PhaserControls as DesignControls, PhaserLayout, SweepRange,
};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_control::{Aimed, Control, Grid, Ports, run_range};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{Feedback, Hz, Normalized, Phase, Samples, Tail};

/// The fastest sweep the rate control allows.
const MAX_RATE: Hz = Hz::new(20.0);

/// The cells an app writes to move a [`Phaser`]; clones share the cells.
///
/// The rate is clamped to `0..=20` Hz, the depth to `0..=1` and the feedback to `0..=0.99`, where
/// the phaser reads them, after the control input has moved them; a cell keeps what was written.
#[derive(Clone, Debug)]
pub struct PhaserControls {
    /// How fast the notches sweep. A control input moves it in octaves: +1 doubles it.
    pub rate: Param<Hz>,
    /// How much of the sweep range the break frequency covers: 1 sweeps all of it and 0 parks it at
    /// the bottom. A control input adds to it.
    pub depth: Param<Normalized>,
    /// How much of the chain's output recirculates into its input, which deepens and sharpens the
    /// notches. A control input adds to it.
    pub feedback: Param<Feedback>,
}

/// A phaser over tutti-dsp-time-varying-delay: on each channel a chain of first-order all-pass
/// sections `(c + z^-1) / (1 + c z^-1)` at one break frequency that an oscillator sweeps across a
/// [`SweepRange`], with the chain's output fed back into its input.
///
/// One all-pass has gain 1 at every frequency and a phase that falls from 0 at DC to a half turn at
/// Nyquist (a quarter turn at its break frequency), so a chain of `N` stages falls `N` half turns,
/// and the sum of the chain's output with the direct signal has a notch wherever that phase passes
/// an odd multiple of a half turn: `N / 2` of them (rounded down), at the frequencies `f` with
/// `tan(pi f / fs) = g tan((2 m + 1) pi / (2 N))` for `m = 0, 1, ..` and `g = tan(pi f_break /
/// fs)`. Two stages put the one notch at the break frequency itself. The output is the chain's, the wet signal: the sum with the
/// direct signal is the graph's mix.
///
/// The break frequency at frame `n` is `min + (max - min) * depth * (1 + sin(2 pi (rate n / fs +
/// c * spread))) / 2` on channel `c`, with the oscillator at phase 0 at frame 0 of the graph's
/// outputs. The stage is the dsp's orthogonal form, which is lossless however the coefficient
/// moves, so the sweep and the feedback cannot overflow.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the rate control input, mono, an offset in octaves;
/// 3. audio input 2: the depth control input, mono, an offset added to the depth;
/// 4. audio input 3: the feedback control input, mono, an offset added to the feedback;
/// 5. audio output 0: the chain's output, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The sweep range and the number of stages are chosen when the node is built. The top of the range
/// is kept at 0.9 of the Nyquist frequency of the sample rate the node is prepared for
/// (`SweepRange::ceiling`), where a stage's delay stays bounded, and the bottom under the top.
///
/// The phaser is aimed at every frame that is a multiple of [`GRID`] (counted from frame 0 of the
/// graph's outputs, so the output does not depend on where the blocks were cut), at the value each
/// control has at that frame. The depth and the feedback reach it in [`GRID`] frames; the rate keeps
/// the oscillator's phase. The design is made again only when a value it is made from moved.
///
/// # Latency, tail and idle
///
/// The latency is none: the sweep is the effect. The dsp proves no tail for a phaser
/// (`Phaser::tail` is `Tail::Unknown`), so the node reports idle once the signal and the three
/// control inputs are silent and every chain is exactly at rest (`Phaser::is_at_rest`), clearing
/// nothing, and the first call after a skip moves the oscillator on by the frames skipped
/// (`Phaser::advance`), so honouring a report and dropping it give the same bits. A rate written to the cell while the node is skipped sweeps
/// the whole skip at the new rate. A node first called past frame 0 of the graph's outputs takes
/// the frames before it as skipped.
///
/// # Example
///
/// ```
/// use core::num::NonZeroUsize;
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_time_varying_delay::SweepRange;
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_delay::Phaser;
/// use tutti_units::{Feedback, Hz};
///
/// let (mut phaser, controls) = Phaser::<f32>::new(
///     ChannelMap::STEREO,
///     NonZeroUsize::new(4).unwrap(),
///     SweepRange::DEFAULT,
/// );
/// controls.rate.store(Hz::new(0.5));
/// controls.feedback.store(Feedback::new(0.7).unwrap());
/// let (declaration, _processor) = phaser.prepare(&RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 4);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Phaser<F> {
    map: ChannelMap,
    stages: NonZeroUsize,
    range: SweepRange,
    spread: Phase,
    rate: Param<Hz>,
    depth: Param<Normalized>,
    feedback: Param<Feedback>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Phaser<F> {
    /// A phaser over `map` of `stages` all-pass sections sweeping `range`, at the dsp's gentle
    /// default (0.3 Hz, half depth, half feedback) and the cells that move them, with the channels'
    /// oscillators in phase.
    #[must_use]
    pub fn new(map: ChannelMap, stages: NonZeroUsize, range: SweepRange) -> (Self, PhaserControls) {
        let start = DesignControls::DEFAULT;
        let controls = PhaserControls {
            rate: Param::new(start.rate),
            depth: Param::new(start.depth),
            feedback: Param::new(start.feedback),
        };
        let node = Self {
            map,
            stages,
            range,
            spread: Phase::START,
            rate: controls.rate.clone(),
            depth: controls.depth.clone(),
            feedback: controls.feedback.clone(),
            float: PhantomData,
        };
        (node, controls)
    }

    /// The phaser with channel `c`'s oscillator `c * spread` cycles ahead of channel 0's: a quarter
    /// cycle makes a stereo phaser wide.
    #[must_use]
    pub const fn with_spread(mut self, spread: Phase) -> Self {
        self.spread = spread;
        self
    }
}

/// The dsp controls for the rate, the depth and the feedback, in that order.
fn aim(values: [f64; 3]) -> DesignControls {
    DesignControls {
        rate: Hz::new(values[0]),
        depth: Normalized::clamped(values[1]),
        feedback: Feedback::clamped(values[2]),
    }
}

impl<F: Float> Node<F> for Phaser<F> {
    fn prepare(
        &mut self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = config.sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let sweep = Control::declare(
            &mut ports,
            self.rate.clone(),
            Offset::Octaves,
            Hz::ZERO..=MAX_RATE,
        );
        let depth = Control::declare(
            &mut ports,
            self.depth.clone(),
            Offset::Linear,
            Normalized::NEUTRAL..=Normalized::MAX,
        );
        let feedback = Control::declare(
            &mut ports,
            self.feedback.clone(),
            Offset::Linear,
            Feedback::NEUTRAL..=Feedback::MAX_STABLE,
        );
        let out = ports.audio_output(self.map);
        // The top of the range stays under the ceiling of the rate, the bottom under the top.
        let top = Hz::new(self.range.max().get().min(SweepRange::ceiling(rate).get()));
        let bottom = Hz::new(self.range.min().get().min(top.get()));
        let range = SweepRange::new(bottom, top).map_err(PrepareError::failed)?;
        let layout = PhaserLayout::new(
            self.map.channels(),
            rate,
            self.stages,
            range,
            Samples::new(GRID),
        )
        .map_err(PrepareError::failed)?
        .with_spread(self.spread);
        let aimed = [sweep.value(), depth.value(), feedback.value()];
        let phaser = Design::new(&layout, &aim(aimed));
        ports.set_latency(phaser.latency());
        let processor = PhaserProcessor {
            phaser,
            aimed: Aimed::new(aimed),
            idle: Idle::new(Tail::Unknown),
            signal,
            rate: sweep,
            depth,
            feedback,
            out,
        };
        Ok(ports.finish_unwoken(processor))
    }
}

struct PhaserProcessor<F: Float> {
    phaser: Design<F>,
    aimed: Aimed<3>,
    idle: Idle,
    signal: AudioInput,
    rate: Control<Hz>,
    depth: Control<Normalized>,
    feedback: Control<Feedback>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for PhaserProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        let skipped = self.idle.skipped(first, frames);
        let resumed = self.idle.resumed();
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.rate.is_silent(&inputs)
                && self.depth.is_silent(&inputs)
                && self.feedback.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                if resumed && start == 0 {
                    // The calls that were skipped ran on silent control inputs: the phaser is at
                    // the cells' values, and its oscillator is the skipped frames on.
                    let rest = [self.rate.value(), self.depth.value(), self.feedback.value()];
                    self.phaser.retarget(&aim(rest));
                    self.phaser.jump_to_target();
                    self.phaser.advance(skipped);
                    self.aimed = Aimed::new(rest);
                }
                if cell.on_grid {
                    let values = [
                        self.rate.at(&inputs, start),
                        self.depth.at(&inputs, start),
                        self.feedback.at(&inputs, start),
                    ];
                    if self.aimed.moved(values) {
                        self.phaser.retarget(&aim(values));
                    }
                }
                run_range(&input, &mut output, cell.range, |block| {
                    self.phaser.process(block)
                });
            }
        }
        if quiet {
            self.idle.set_tail(self.phaser.tail(Idle::FLOOR));
        }
        if self.idle.rest_at(
            quiet,
            frames,
            &mut self.phaser,
            Design::is_at_rest,
            Design::reset,
        ) {
            io.report_idle();
        }
    }
}
