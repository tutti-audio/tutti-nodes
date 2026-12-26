//! The pitch shifter node.

use crate::geometry::cola;
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{ChannelMap, Float, Planes, PlanesMut};
use tutti_dsp_delay_line::DelayLine;
use tutti_dsp_interpolation::{Modulation, Offset, Ramp};
use tutti_dsp_stft::{self as dsp, FftFloat, HopSize, PitchShift, StftError, WindowLength};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports};
use tutti_param::{Controls, Param};
use tutti_units::{Mix, SampleRate, Samples, Semitones, StretchFactor, Tail};

/// The step of the control grid, in frames: the shift and the mix are taken at every frame that is
/// a multiple of it, counted from frame 0 of the graph's outputs, and the mix ramps over it.
const GRID: usize = 16;

/// The cells an app writes to move a [`PitchShifter`]; clones share the cells.
#[derive(Clone, Debug, Controls)]
pub struct PitchShifterControls {
    /// The shift, in semitones, from -24 to 24. A control input adds to it, in semitones.
    pub semitones: Param<Semitones>,
    /// The blend of the input (0) and the shifted signal (1). A control input adds to it.
    pub mix: Param<Mix>,
}

/// A pitch shifter over `tutti_dsp_stft::PitchShifter`: every channel moved in pitch by the same
/// shift at the same duration, blended with the input delayed to match.
///
/// The output at a frame is `dry * (1 - mix) + wet * mix`, with `wet` the dsp's shifter and `dry`
/// the input [latency](#latency-tail-and-idle) frames late. A sample of the input that is not
/// finite reads as 0 to the shifter and passes through the dry side.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the semitones control input, mono, an offset in semitones;
/// 3. audio input 2: the mix control input, mono, an offset added to the mix;
/// 4. audio output 0: the blend, of the signal's map.
///
/// # Controls
///
/// The shift is taken at every frame that is a multiple of 16 counted from frame 0 of the graph's
/// outputs, and applies from the next frame the shifter reads. A frame step cannot pass the window,
/// so a shift whose frequency ratio is under `hop / window` reads as that ratio (at a hop of a
/// quarter of the window that is two octaves down, the end of the range). The mix is taken on the same grid and reaches a new
/// value in a line over 16 frames; its control input is added at every frame.
///
/// # Latency, tail and idle
///
/// The latency is the dsp shifter's: the window and its lead. After the last nonzero input the
/// output ends within the latency plus the dsp's tail for the shift (the longest of the shifts in
/// force since that sample). The node then writes zeros and reports idle. The stream starts at the
/// first sound, and from a rest after it the dsp's stream
/// is moved on without its transforms (`PitchShifter::advance`), over the frames the node is called
/// for and those it is skipped for, so what follows is what running the silence gives, the same bits
/// whatever the renderer's blocks and whether or not it skipped.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_spectral::{HopSize, PitchShifter, WindowLength};
/// use tutti_units::{Mix, Samples, Semitones};
///
/// let (mut shifter, _controls) = PitchShifter::<f32>::new(
///     ChannelMap::MONO,
///     WindowLength::new(Samples::new(2_048)).unwrap(),
///     HopSize::new(Samples::new(512)).unwrap(),
///     Semitones::new(-12.0),
///     Mix::WET,
/// )?;
/// let (declaration, _processor) = prepare_alone(&mut shifter, &RenderConfig::default()).unwrap();
/// assert_eq!(declaration.audio_outputs().len(), 1);
/// # Ok::<(), tutti_nodes_spectral::StftError>(())
/// ```
#[derive(Debug)]
pub struct PitchShifter<F> {
    map: ChannelMap,
    window: WindowLength,
    hop: HopSize,
    semitones: Param<Semitones>,
    mix: Param<Mix>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float + FftFloat> PitchShifter<F> {
    /// A shifter of `map` with a Hann window of `window` frames advanced by `hop`, at `semitones`
    /// and `mix`, and the cells that move them.
    ///
    /// # Errors
    ///
    /// A [`StftError`] when the squared window does not overlap-add to a constant at that hop: a
    /// Hann window takes a hop of a quarter of its length or an integer part of that.
    pub fn new(
        map: ChannelMap,
        window: WindowLength,
        hop: HopSize,
        semitones: Semitones,
        mix: Mix,
    ) -> Result<(Self, PitchShifterControls), StftError> {
        cola(SampleRate::HZ_48000, window, hop)?;
        let controls = PitchShifterControls {
            semitones: Param::new(semitones),
            mix: Param::new(mix),
        };
        let node = Self {
            map,
            window,
            hop,
            semitones: controls.semitones.clone(),
            mix: controls.mix.clone(),
            float: PhantomData,
        };
        Ok((node, controls))
    }
}

/// The dsp shift of `semitones`.
fn shift_of(semitones: f64) -> PitchShift {
    PitchShift::clamped(Semitones::new(semitones).to_cents().get())
}

/// The frames of `tail`; the dsp's shifter states a finite one or none.
fn frames_of(tail: Tail) -> u64 {
    match tail {
        Tail::Finite(frames) => frames.get() as u64,
        _ => 0,
    }
}

impl<F: Float + FftFloat> Node<F> for PitchShifter<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let config = cx.config();
        let geometry =
            cola(config.sample_rate(), self.window, self.hop).map_err(PrepareError::failed)?;
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let range = |shift: PitchShift| Semitones::new(shift.get() / 100.0);
        let semitones = Control::declare(
            &mut ports,
            self.semitones.clone(),
            Offset::Linear,
            range(PitchShift::MIN)..=range(PitchShift::MAX),
        );
        let mix = Control::declare(
            &mut ports,
            self.mix.clone(),
            Offset::Linear,
            Mix::DRY..=Mix::WET,
        );
        let out = ports.audio_output(self.map);

        let width = self.map.channels();
        let mut shifter = dsp::PitchShifter::<F>::new(width, geometry);
        let latency = shifter.latency();
        ports.set_latency(latency);
        let designed = semitones.value();
        shifter.retarget(StretchFactor::UNITY, shift_of(designed));
        let channels = width.count();
        let block = config.max_block().get();
        let processor = PitchShifterProcessor {
            tail: frames_of(shifter.tail()),
            longest_tail: 0,
            designed: DesignedValues::new([designed]),
            shifter,
            dry: (0..channels)
                .map(|_| DelayLine::new(latency.get()))
                .collect(),
            latency: latency.get().get(),
            clean: vec![F::ZERO; channels * block],
            wet: vec![F::ZERO; channels * block],
            ramp: Ramp::new(mix.value()).with_steps(Samples::new(GRID)),
            last_sound: 0,
            resting: true,
            started: false,
            next: 0,
            fresh: true,
            signal,
            semitones,
            mix,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct PitchShifterProcessor<F: Float + FftFloat> {
    shifter: dsp::PitchShifter<F>,
    dry: Vec<DelayLine<F>>,
    latency: usize,
    /// The input with its non-finite samples zeroed, a plane of `frames` for each channel.
    clean: Vec<F>,
    /// The shifter's output, laid out as `clean`.
    wet: Vec<F>,
    ramp: Ramp<f64>,
    designed: DesignedValues<1>,
    /// The dsp's tail for the shift in force, in frames.
    tail: u64,
    /// The longest `tail` since the last nonzero input.
    longest_tail: u64,
    /// The graph frame of the last nonzero input.
    last_sound: u64,
    /// Whether the output has ended since the last nonzero input, so the stream is not run.
    resting: bool,
    started: bool,
    /// The frame after the last call's block.
    next: u64,
    /// Whether no sound has reached the stream, which then starts at its first.
    fresh: bool,
    signal: AudioInput,
    semitones: Control<Semitones>,
    mix: Control<Mix>,
    out: AudioOutput,
}

impl<F: Float + FftFloat> PitchShifterProcessor<F> {
    fn aim(&mut self, semitones: f64) {
        if self.designed.update([semitones]) {
            self.shifter
                .retarget(StretchFactor::UNITY, shift_of(semitones));
            self.tail = frames_of(self.shifter.tail());
        }
        self.longest_tail = self.longest_tail.max(self.tail);
    }

    /// The frames after the last nonzero input that the output can sound for.
    fn ring(&self) -> u64 {
        self.latency as u64 + self.longest_tail
    }

    /// Starts the stream again from silence, as a new one. The dry lines hold only zeros by then.
    /// Moves a resting stream on by `frames` frames of silence.
    fn pass(&mut self, frames: u64) {
        self.shifter
            .advance(Samples::new(usize::try_from(frames).unwrap_or(usize::MAX)));
    }

    /// Runs the frames `run` of the block and writes their blend; `cell` is the grid stretch they
    /// are in, `mix` the ramped mix over it and `offsets` the mix control input over it.
    fn play(
        &mut self,
        input: &Planes<'_, F>,
        output: &mut PlanesMut<'_, F>,
        run: Range<usize>,
        cell_start: usize,
        mix: &impl Fn(usize) -> f64,
        offsets: &Modulation<'_, F>,
    ) {
        if run.is_empty() {
            return;
        }
        let width = self.shifter.width();
        let samples = width.count() * input.frames().get();
        let (Ok(clean), Ok(mut wet)) = (
            Planes::new(&self.clean[..samples], width),
            PlanesMut::new(&mut self.wet[..samples], width),
        ) else {
            return;
        };
        let mut wet_run = wet.slice_mut(run.clone());
        if self
            .shifter
            .process(clean.slice(run.clone()), wet_run.reborrow())
            .is_err()
        {
            wet_run.silence();
        }
        let latency = Samples::new(self.latency);
        for (c, line) in self.dry.iter_mut().enumerate() {
            let (x, w) = (input.plane(c), wet.plane(c));
            let y = output.plane_mut(c);
            for i in run.clone() {
                line.push(x[i]);
                let k = i - cell_start;
                let m = Mix::clamped(offsets.apply(mix(k), k)).get();
                y[i] =
                    line.read_whole(latency) * F::from_design(1.0 - m) + w[i] * F::from_design(m);
            }
        }
    }
}

impl<F: Float + FftFloat> Processor<F> for PitchShifterProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its shift at once; the mix has reached its value
        // long before the first output.
        if !self.started && first.get() > 0 {
            self.aim(self.semitones.value());
        }
        // The frames the node was skipped for, which only a resting one is.
        if self.started && self.resting {
            self.pass(first.get().saturating_sub(self.next));
        }
        self.started = true;
        self.next = first.get() + frames.get() as u64;
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.semitones.is_silent(&inputs)
                && self.mix.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            output.silence();
            let block = frames.get();
            for c in 0..self.dry.len() {
                for (to, &x) in self.clean[c * block..][..block]
                    .iter_mut()
                    .zip(input.plane(c))
                {
                    *to = if x.is_finite() { x } else { F::ZERO };
                }
            }
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                if cell.on_grid {
                    let semitones = self.semitones.value_at(&inputs, start);
                    self.aim(semitones);
                    self.ramp.retarget(self.mix.value());
                }
                let ramp = self.ramp.block(Samples::new(cell.range.len()));
                let mix = |k| ramp.value_at(k);
                let offsets = self.mix.modulation(&inputs, cell.range.clone());
                let mut from = start;
                for i in cell.range.clone() {
                    let frame = first.get() + i as u64;
                    if (0..self.dry.len()).any(|c| input.plane(c)[i] != F::ZERO) {
                        if self.resting {
                            if core::mem::replace(&mut self.fresh, false) {
                                self.shifter.reset();
                            } else {
                                self.pass((i - from) as u64);
                            }
                            self.resting = false;
                            self.longest_tail = self.tail;
                            from = i;
                        }
                        self.fresh = false;
                        self.last_sound = frame;
                    } else if !self.resting && frame - self.last_sound > self.ring() {
                        self.play(&input, &mut output, from..i, start, &mix, &offsets);
                        self.resting = true;
                        from = i;
                    }
                }
                if self.resting {
                    self.pass((cell.range.end - from) as u64);
                } else {
                    self.play(
                        &input,
                        &mut output,
                        from..cell.range.end,
                        start,
                        &mix,
                        &offsets,
                    );
                }
            }
        }
        if quiet && self.resting {
            io.report_idle();
        }
    }
}
