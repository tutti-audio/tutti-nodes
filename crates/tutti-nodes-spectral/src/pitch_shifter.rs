//! The pitch shifter node.

use crate::geometry::cola;
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{ChannelMap, Float, Planes, PlanesMut};
use tutti_dsp_delay_line::DelayLine;
use tutti_dsp_interpolation::{Modulation, Offset, Ramp};
use tutti_dsp_stft::{self as dsp, FftFloat, HopSize, PitchShift, StftError, WindowLength};
use tutti_graph_controls::{Control, DesignedValues, Grid, Ports};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::{Controls, Param};
use tutti_units::{Mix, SampleRate, Samples, Semitones, StretchFactor, Tail};

/// The step of the control grid, in frames: the shift and the mix are taken at every frame that is
/// a multiple of it, counted from frame 0 of the graph's outputs, and the mix ramps over it.
const GRID: usize = 16;

/// The knobs of a [`PitchShifter`].
///
/// Keep them when the node goes into the graph. Clones are the same knobs.
#[derive(Clone, Debug, Controls)]
pub struct PitchShifterControls {
    /// The shift in semitones, from -24 to 24: 12 is an octave up, -12 an octave down.
    pub semitones: Param<Semitones>,
    /// How much of the shifted signal is heard: 0 is the input alone, 1 the shifted signal alone.
    pub mix: Param<Mix>,
}

/// Raises or lowers the pitch of a signal without changing its speed.
///
/// Use it to tune a voice up or down, or with a mix around one half to add a harmony a fixed
/// interval away. Every channel is shifted alike.
///
/// The output is `input × (1 - mix) + shifted × mix`. The input is delayed by the node's latency,
/// so the two stay in time.
///
/// # Choosing the window and hop
///
/// The sound is processed in overlapping pieces. The *window* is the length of a piece and the
/// *hop* how far apart two pieces start. A window of 2048 frames with a hop of 512 is a good
/// start at 48 kHz. A longer window keeps low notes cleaner and adds latency. Each piece is faded
/// in and out by a *Hann window*.
///
/// The hop must be a quarter of the window, or that divided by a whole number.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the semitones control input, mono: semitones to add |
/// | audio input 2 | the mix control input, mono: what to add to the mix |
/// | audio output 0 | the result, with the signal's channels |
///
/// # Changing the settings
///
/// See [Changing a control](crate#changing-a-control). A new mix is reached in a straight line over
/// 16 frames, and its control input is added at every frame. A new shift applies from the next
/// piece the shifter reads.
///
/// A shift down cannot go below the ratio `hop / window`. With a hop of a quarter of the window,
/// that is two octaves down, the end of the range anyway.
///
/// # Latency, tail and idle
///
/// The latency is a little more than the window, and the graph is told it. After the input falls
/// silent the output rings on for that long plus a tail that depends on the shift. The node then
/// rests.
///
/// Resting changes nothing that is heard: the output is the same as if it had kept processing
/// silence. A NaN or infinity in the input reaches the dry side only.
///
/// # Examples
///
/// A 440 Hz tone, raised an octave to 880 Hz. The node runs alone here, without a graph:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_spectral::{HopSize, PitchShifter, WindowLength};
/// use tutti_units::{Mix, Samples, Semitones};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::Frame;
///
/// let window = WindowLength::new(Samples::new(2_048)).ok_or("window")?;
/// let hop = HopSize::new(Samples::new(512)).ok_or("hop")?;
/// let (mut shifter, _knobs) =
///     PitchShifter::<f32>::new(ChannelMap::MONO, window, hop, Semitones::new(12.0), Mix::WET)?;
///
/// let mut rig = NodeRig::prepare(&mut shifter, RenderConfig::default()).map_err(|e| e.to_string())?;
/// let [signal, _semitones, _mix] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// let tone = |hz: f32, n: usize| (std::f32::consts::TAU * hz * n as f32 / 48_000.0).sin();
/// let mut heard = Vec::new();
/// for block in 0..94usize {
///     for (i, x) in rig.audio_input_mut(signal).plane_mut(0)[..512].iter_mut().enumerate() {
///         *x = tone(440.0, block * 512 + i);
///     }
/// #     let start = OutputFrame::new(
/// #         Frame::new(block as u64 * 512),
/// #         Alignment::ZERO,
/// #         Arrival::ZERO,
/// #     );
///     rig.run(Samples::new(512), start)?;
///     heard.extend_from_slice(&rig.audio_output(out).plane(0)[..512]);
/// }
///
/// // Count the upward zero crossings in half a second: the frequency is twice that.
/// let crossings = heard[24_000..48_000].windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
/// assert!((crossings as i32 - 440).abs() <= 3, "{crossings}");
/// # Ok::<(), Box<dyn std::error::Error>>(())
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
    /// Creates a shifter for the channels of `map`, and its knobs.
    ///
    /// `window` and `hop` set the pieces the sound is processed in, and `semitones` and `mix` are
    /// where the knobs start.
    ///
    /// # Errors
    ///
    /// Returns a [`StftError`] if the hop is not a quarter of the window or that divided by a whole
    /// number.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_spectral::{HopSize, PitchShifter, WindowLength};
    /// use tutti_units::{Mix, Samples, Semitones};
    ///
    /// let window = WindowLength::new(Samples::new(2_048)).ok_or("window")?;
    /// let half = HopSize::new(Samples::new(1_024)).ok_or("hop")?;
    /// let quarter = HopSize::new(Samples::new(512)).ok_or("hop")?;
    /// let fifth = Semitones::new(7.0);
    ///
    /// assert!(PitchShifter::<f32>::new(ChannelMap::STEREO, window, quarter, fifth, Mix::WET).is_ok());
    /// // Half a window is too large a hop.
    /// assert!(PitchShifter::<f32>::new(ChannelMap::STEREO, window, half, fifth, Mix::WET).is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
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
