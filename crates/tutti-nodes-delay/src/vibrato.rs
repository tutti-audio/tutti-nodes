//! The vibrato: a delay line read at a delay that sweeps a pitch.

use crate::GRID;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_delay_line::{DelayTime, InterpolationMode};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_dsp_time_varying_delay::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_time_varying_delay::{
    ModulatedDelay, ModulatedDelayLayout, ModulatedDelaySignals, Sweep, Vibrato as Engine,
    VibratoSignals,
};
use tutti_graph_controls::{Control, DesignedValues, Grid, LinearLaw, OctaveLaw, Ports, run_range};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_graph_transport::tempo_sync::{Rate, Song};
use tutti_graph_transport::{TransportReadings, TransportSource};
use tutti_param::{Controls, Param};
use tutti_units::{BeatDuration, Cents, Frame, Hz, Samples, Seconds, Tail};

/// The longest delay the line holds, which no centre and depth of the controls' ranges pass.
const LONGEST: DelayTime = DelayTime::new(Seconds::new(0.05)).unwrap();

/// The largest centre: the line less a depth of 20 ms, which the swing of 100 cents holds down to
/// a rate of about 0.5 Hz.
const MAX_CENTRE: Seconds = Seconds::new(0.03);

/// The largest swing.
const MAX_SWING: Cents = Cents::new(100.0);

/// The fastest rate.
const MAX_RATE: Hz = Hz::new(20.0);

/// The knobs of a [`Vibrato`]: centre, swing and rate.
///
/// Clones are the same knobs. A knob keeps what you wrote, and the node limits it when it reads it.
///
/// What a control input adds is limited by the delay alone. The delay stays within 50 ms, and a
/// swing or a rate under zero counts as zero.
#[derive(Clone, Debug, Controls)]
pub struct VibratoControls {
    /// The delay the sweep moves around, from 0 to 30 ms.
    ///
    /// The control input adds seconds.
    pub centre: Param<Seconds>,
    /// How far the pitch rises at its highest, from 0 to 100 cents (a semitone).
    ///
    /// The control input adds cents.
    pub swing: Param<Cents>,
    /// How many times a second the pitch goes round, from 0 to 20 Hz.
    ///
    /// The control input moves it in octaves: +1 doubles it.
    pub rate: Param<Hz>,
}

/// The knobs of a [`Vibrato`] made with [`synced`](Vibrato::synced).
///
/// Clones are the same knobs.
#[derive(Clone, Debug, Controls)]
pub struct SyncedVibratoControls {
    /// The delay the sweep moves around, as [`VibratoControls::centre`].
    pub centre: Param<Seconds>,
    /// How far the pitch rises, as [`VibratoControls::swing`].
    pub swing: Param<Cents>,
    /// The length of one cycle of the pitch in beats: 1 is a quarter note.
    ///
    /// A length that is not above zero and finite holds the sweep at the start of its first cycle,
    /// with no movement.
    pub division: Param<BeatDuration>,
    /// What the node reports about its transport.
    #[controls(skip)]
    pub readings: TransportReadings,
}

/// A vibrato: makes the pitch of a sound waver up and down.
///
/// It delays the signal by a time that a slow wave keeps longer and shorter, which bends the pitch.
/// You set how far the pitch goes, in *cents* (hundredths of a semitone), and the node works out
/// how far the delay has to move.
///
/// The output is the wavering copy alone, with no feedback. All channels waver together.
///
/// # Examples
///
/// With no swing, a vibrato is a plain delay at its centre, here 2 ms or 96 frames:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_delay::Vibrato;
/// use tutti_units::{Cents, Hz, Seconds};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut vibrato, _knobs) = Vibrato::<f32>::new(
///     ChannelMap::MONO,
///     Seconds::new(0.002),
///     Cents::new(0.0),
///     Hz::new(5.0),
/// );
///
/// let mut rig = NodeRig::prepare(&mut vibrato, RenderConfig::default())?;
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<4>()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0).fill(1.0);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(512), start)?;
///
/// let heard = rig.audio_output(out).plane(0);
/// assert!(heard[..90].iter().all(|&y| y == 0.0));
/// assert!((heard[200] - 1.0).abs() < 1e-3);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to the constructor |
/// | audio input 1 | the centre control input, mono: seconds to add |
/// | audio input 2 | the swing control input, mono: cents to add |
/// | audio input 3 | the rate control input, mono: octaves to move (not on a synced node) |
/// | audio output 0 | the delayed signal, with the signal's channels |
///
/// # Choosing the settings
///
/// Keep the centre at least as long as the depth, the distance the delay moves to each side.
/// Otherwise the bottom of the sweep is cut flat and the pitch is distorted.
///
/// The depth is `(2^(swing / 1200) - 1) / (2π rate)` seconds, so a slow vibrato needs a long one:
/// 100 cents at 0.5 Hz needs 19 ms. The delay line holds 50 ms, so under about 0.5 Hz a swing of
/// 100 cents comes out smaller.
///
/// A swing or a rate of zero leaves a plain delay at the centre.
///
/// # Changing the settings
///
/// The node looks at its knobs every 16 frames. A new centre, swing or rate glides, by at most an
/// eighth of a frame of delay for each frame.
///
/// The control inputs are not glided. The depth follows the swing and the rate of each frame, so
/// the pitch keeps its swing while the rate moves.
///
/// # Following a song
///
/// A node made with [`synced`](Self::synced) has no rate: a cycle is
/// [`division`](SyncedVibratoControls::division) beats long, starting on each such line of the
/// song. It stands still while the transport is stopped. A jump of the song, or a new length,
/// glides.
///
/// The depth is worked out from the rate the tempo gives, `tempo / (60 * division)` hertz. It moves
/// to a new tempo by the same limited glide.
///
/// A published transport wakes a skipped node. Under a changing tempo or meter, or a loop, the node
/// is not skipped while the transport plays.
///
/// # Latency, tail and idle
///
/// The node has no latency: the sweep is the effect. It rests once every input is silent and the
/// delay line has emptied. See [Resting and skipping](crate#resting-and-skipping).
#[derive(Debug)]
pub struct Vibrato<F> {
    map: ChannelMap,
    centre: Param<Seconds>,
    swing: Param<Cents>,
    rate: Rate,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Vibrato<F> {
    /// Creates a vibrato around the delay `centre` that swings by `swing` at `rate`, and its knobs.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_delay::Vibrato;
    /// use tutti_units::{Cents, Hz, Seconds};
    ///
    /// let (_node, knobs) = Vibrato::<f32>::new(
    ///     ChannelMap::STEREO,
    ///     Seconds::new(0.005),
    ///     Cents::new(50.0), // half a semitone
    ///     Hz::new(5.0),
    /// );
    /// knobs.swing.store(Cents::new(30.0));
    /// assert_eq!(knobs.swing.load(), Cents::new(30.0));
    /// ```
    #[must_use]
    pub fn new(
        map: ChannelMap,
        centre: Seconds,
        swing: Cents,
        rate: Hz,
    ) -> (Self, VibratoControls) {
        let controls = VibratoControls {
            centre: Param::new(centre),
            swing: Param::new(swing),
            rate: Param::new(rate),
        };
        let node = Self {
            map,
            centre: controls.centre.clone(),
            swing: controls.swing.clone(),
            rate: Rate::Hertz(controls.rate.clone()),
            float: PhantomData,
        };
        (node, controls)
    }

    /// Creates a vibrato locked to a song, one cycle every `division` beats, and its knobs.
    ///
    /// # Examples
    ///
    /// A cycle every eighth note:
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_delay::tutti_timeline::Transport;
    /// use tutti_nodes_delay::{TransportPublisher, Vibrato};
    /// use tutti_tempo::TempoMap;
    /// use tutti_units::{BeatDuration, Bpm, Cents, SampleRate, Samples, Seconds};
    ///
    /// let transport = TransportPublisher::new(Transport::new(
    ///     TempoMap::constant(Bpm::new(120.0).unwrap()),
    ///     Default::default(),
    ///     SampleRate::HZ_48000,
    ///     Samples::new(512),
    /// ));
    /// let (_node, knobs) = Vibrato::<f32>::synced(
    ///     ChannelMap::STEREO,
    ///     Seconds::new(0.005),
    ///     Cents::new(30.0),
    ///     &transport,
    ///     BeatDuration::new(0.5),
    /// );
    /// assert_eq!(knobs.division.load(), BeatDuration::new(0.5));
    /// ```
    #[must_use]
    pub fn synced(
        map: ChannelMap,
        centre: Seconds,
        swing: Cents,
        transport: impl Into<TransportSource>,
        division: BeatDuration,
    ) -> (Self, SyncedVibratoControls) {
        let (transport_losses, readings) = TransportReadings::new();
        let controls = SyncedVibratoControls {
            centre: Param::new(centre),
            swing: Param::new(swing),
            division: Param::new(division),
            readings,
        };
        let node = Self {
            map,
            centre: controls.centre.clone(),
            swing: controls.swing.clone(),
            rate: Rate::Beats(
                transport.into(),
                controls.division.clone(),
                transport_losses,
            ),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The centre, the swing and the rate, in that order, as the dsp takes them.
fn controls(values: [f64; 3]) -> (Seconds, Cents, Hz) {
    (
        Seconds::new(values[0]),
        Cents::new(values[1]),
        Hz::new(values[2]),
    )
}

impl<F: Float> Node<F> for Vibrato<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let centre = Control::declare(
            &mut ports,
            self.centre.clone(),
            LinearLaw,
            Seconds::ZERO..=MAX_CENTRE,
        );
        let swing = Control::declare(
            &mut ports,
            self.swing.clone(),
            LinearLaw,
            Cents::new(0.0)..=MAX_SWING,
        );
        let layout = ModulatedDelayLayout::new(
            self.map.channels(),
            cx.config().sample_rate(),
            LONGEST,
            Samples::new(GRID),
        )
        .with_interpolation(InterpolationMode::CubicHermite);
        let rate = match &self.rate {
            Rate::Hertz(cell) => {
                Control::declare(&mut ports, cell.clone(), OctaveLaw, Hz::new(0.0)..=MAX_RATE)
            }
            Rate::Beats(transport, division, transport_losses) => {
                let song = Song::new(transport, division.clone(), transport_losses.clone(), cx)
                    .map_err(PrepareError::failed)?;
                let out = ports.audio_output(self.map);
                // The first call takes the cells and the tempo at once, so the depth here is of no
                // rate.
                let designed = [centre.value(), swing.value(), 0.0];
                let delay = ModulatedDelay::new(&layout, &moving(designed, 0.0));
                let latency = delay.latency();
                ports.set_latency(latency);
                let processor = SyncedVibratoProcessor {
                    delay,
                    designed: DesignedValues::new(designed),
                    aimed: designed,
                    speed: 0.0,
                    idle: Idle::new(latency, Tail::Unknown),
                    stale: false,
                    song,
                    signal,
                    centre,
                    swing,
                    out,
                };
                return Ok(ports.finish(processor));
            }
        };
        let out = ports.audio_output(self.map);
        let designed = [centre.value(), swing.value(), rate.value()];
        let (at, swung, speed) = controls(designed);
        let delay = Engine::new(&layout, at, swung, speed);
        let latency = delay.latency();
        ports.set_latency(latency);
        let processor = VibratoProcessor {
            delay,
            designed: DesignedValues::new(designed),
            idle: Idle::new(latency, Tail::Unknown),
            signal,
            centre,
            swing,
            rate,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct VibratoProcessor<F: Float> {
    delay: Engine<F>,
    designed: DesignedValues<3>,
    idle: Idle,
    signal: AudioInput,
    centre: Control<Seconds>,
    swing: Control<Cents>,
    rate: Control<Hz>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for VibratoProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once: the frames before it run on them.
        let adding = self.idle.is_first_call() && first.get() > 0;
        if adding {
            let values = [self.centre.value(), self.swing.value(), self.rate.value()];
            if self.designed.update(values) {
                let (at, swung, speed) = controls(values);
                self.delay.retarget(at, swung, speed);
            }
            self.delay.jump_to_target();
        }
        // The oscillator and the ramps run through the skipped frames before any cell is read, so a
        // woken node runs them on the values it had.
        self.delay.advance(self.idle.start_block(first, frames));
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.centre.is_silent(&inputs)
                && self.swing.is_silent(&inputs)
                && self.rate.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                if cell.on_grid {
                    let values = [self.centre.value(), self.swing.value(), self.rate.value()];
                    if self.designed.update(values) {
                        let (at, swung, speed) = controls(values);
                        self.delay.retarget(at, swung, speed);
                    }
                }
                let signals = VibratoSignals {
                    centre: self.centre.modulation(&inputs, cell.range.clone()),
                    swing: self.swing.modulation(&inputs, cell.range.clone()),
                    rate: self.rate.modulation(&inputs, cell.range.clone()),
                };
                run_range(&input, &mut output, cell.range, |block| {
                    self.delay.process(signals, block)
                });
            }
        }
        if quiet {
            self.idle.set_tail(self.delay.tail(Idle::FLOOR));
        }
        if self.idle.rest_runner(
            quiet,
            frames,
            &mut self.delay,
            Engine::is_at_rest,
            // A reset would end the glide of the delay; `advance` forgets the lines of a node
            // that is skipped meanwhile.
            |delay| {
                if !delay.is_ramping() {
                    delay.reset();
                }
            },
        ) {
            io.report_idle();
        }
    }
}

/// The sweep of the centre, the swing and the rate, in that order, with its oscillator at `speed`
/// cycles a second: a synced vibrato's oscillator follows the song, and the rate of the tempo sets
/// only the depth.
fn moving(values: [f64; 3], speed: f64) -> Sweep {
    let (centre, swing, rate) = controls(values);
    Sweep {
        rate: Hz::new(speed),
        ..Sweep::vibrato_clamped(centre, swing, rate)
    }
}

/// The depth in seconds, inside the line, of a swing in cents at a rate in hertz.
fn depth_of(swing: f64, rate: f64) -> f64 {
    let sweep = Sweep::vibrato_clamped(Seconds::ZERO, Cents::new(swing), Hz::new(rate));
    sweep.depth.get().min(LONGEST.get().get())
}

/// A vibrato locked to a song: the dsp's swept delay, whose oscillator can be located, at the sweep
/// of the swing and the tempo's rate.
struct SyncedVibratoProcessor<F: Float> {
    delay: ModulatedDelay<F>,
    designed: DesignedValues<3>,
    /// The centre, the swing and the rate the delay is aimed at.
    aimed: [f64; 3],
    /// The cycles a second the delay's oscillator runs at: the song's, 0 while it is stopped.
    speed: f64,
    idle: Idle,
    /// Whether the node is to be called again though nothing was written or published since.
    stale: bool,
    song: Song,
    signal: AudioInput,
    centre: Control<Seconds>,
    swing: Control<Cents>,
    out: AudioOutput,
}

impl<F: Float> SyncedVibratoProcessor<F> {
    /// Aims the delay at the cells and at the rate of the tempo at `frame`.
    fn aim(&mut self, frame: Frame, on_grid: bool) {
        let rate = self.song.rate_at(frame, on_grid).get();
        let values = [self.centre.value(), self.swing.value(), rate];
        if self.designed.update(values) {
            self.aimed = values;
            self.delay.retarget(&moving(values, self.speed));
        }
    }
}

impl<F: Float> Processor<F> for SyncedVibratoProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // The first call takes the cells and the tempo at once, since the transport may have been
        // published again since `prepare`.
        if self.idle.is_first_call() {
            self.aim(first, true);
            self.delay.jump_to_target();
        }
        let starting = self.idle.is_first_call();
        let skipped = self.idle.start_block(first, frames);
        self.delay.advance(skipped);
        self.song.advance(skipped);
        if starting {
            // A sweep that starts is where the song is, with no glide to it.
            self.delay.locate(self.song.cycles_at(first));
            self.delay.jump_to_target();
        }
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.centre.is_silent(&inputs)
                && self.swing.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                if cell.on_grid {
                    self.aim(Frame::new(first.get() + cell.range.start as u64), true);
                }
                let Self {
                    delay,
                    aimed,
                    song,
                    speed,
                    centre,
                    swing,
                    ..
                } = self;
                let values = *aimed;
                let [_, swung, rate] = values;
                let still = [F::ZERO];
                song.play(first, &cell, |frame, place| {
                    if place.speed.get().to_bits() != speed.to_bits() {
                        *speed = place.speed.get();
                        delay.retarget(&moving(values, *speed));
                    }
                    if place.jumped {
                        delay.locate(place.cycles);
                    } else {
                        delay.follow(place.cycles);
                    }
                    // What the swing input of the frame adds to the depth, at the rate the delay is
                    // aimed at.
                    let moved = if swing.is_silent(&inputs) {
                        0.0
                    } else {
                        let offsets = swing.modulation(&inputs, frame.clone());
                        depth_of(offsets.apply(swung, 0), rate) - depth_of(swung, rate)
                    };
                    let moved = [F::from_design(moved)];
                    let signals = ModulatedDelaySignals {
                        centre: centre.modulation(&inputs, frame.clone()),
                        depth: Modulation {
                            law: Offset::Linear,
                            frames: &moved,
                        },
                        rate: Modulation {
                            law: Offset::Octaves,
                            frames: &still,
                        },
                        feedback: Modulation {
                            law: Offset::Linear,
                            frames: &still,
                        },
                    };
                    run_range(&input, &mut output, frame, |block| {
                        delay.process(signals, block)
                    });
                });
            }
        }
        if quiet {
            self.idle.set_tail(self.delay.tail(Idle::FLOOR));
        }
        // A block with no point of the grid leaves the aim at the tempo of an earlier publication,
        // which skipped frames would run at, and a tempo that moves along the song moves the depth
        // with no publication: either way the node is to be called again.
        let last = first + Samples::new(frames.get() - 1);
        let now = [
            self.centre.value(),
            self.swing.value(),
            self.song.rate_at(last, false).get(),
        ];
        self.stale =
            !self.song.runs_evenly(first, frames) || self.designed != DesignedValues::new(now);
        if self.idle.rest_runner(
            quiet,
            frames,
            &mut self.delay,
            ModulatedDelay::is_at_rest,
            // A reset would end the glide of the delay; `advance` forgets the lines of a node
            // that is skipped meanwhile.
            |delay| {
                if !delay.is_ramping() {
                    delay.reset();
                }
            },
        ) {
            io.report_idle();
        }
    }

    fn wakes(&mut self, first: Frame, frames: Samples) -> bool {
        self.song.wakes(first, frames) || self.stale
    }
}
