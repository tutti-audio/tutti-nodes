//! The vibrato: a delay line read at a delay that sweeps a pitch.

use crate::GRID;
use crate::sync::{Rate, Song};
use arc_lend::Publisher;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_delay_line::{DelayTime, InterpolationMode};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_dsp_time_varying_delay::{
    ModulatedDelay, ModulatedDelayLayout, ModulatedDelaySignals, Sweep, Vibrato as Engine,
    VibratoSignals,
};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports, run_range};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_rt_metrics::SharedCounter;
use tutti_timeline::Transport;
use tutti_units::{BeatDuration, Cents, Frame, Hz, Losses, Samples, Seconds, Tail};

/// The longest delay the line holds, which no centre and depth of the controls' ranges pass.
const LONGEST: DelayTime = DelayTime::new(Seconds::new(0.05)).unwrap();

/// The largest centre: the line less a depth of 20 ms, which the swing of 100 cents holds down to
/// a rate of about 0.5 Hz.
const MAX_CENTRE: Seconds = Seconds::new(0.03);

/// The largest swing.
const MAX_SWING: Cents = Cents::new(100.0);

/// The fastest rate.
const MAX_RATE: Hz = Hz::new(20.0);

/// The cells an app writes to move a [`Vibrato`]; clones share the cells.
///
/// The centre is clamped to `0..=30` ms, the swing to `0..=100` cents and the rate to `0..=20` Hz
/// where the delay reads them; a cell keeps what was written. What a control input adds is bounded
/// by the delay alone: the centre and the depth stay inside the 50 ms line, a swing or a rate under
/// zero is zero, and the rate stays under half a cycle a frame.
#[derive(Clone, Debug)]
pub struct VibratoControls {
    /// The delay the sweep is centred on. A control input adds seconds, frame by frame.
    pub centre: Param<Seconds>,
    /// The peak rise of the pitch, which sets how far the delay moves either side of the centre.
    /// A control input adds cents, frame by frame.
    pub swing: Param<Cents>,
    /// How fast the pitch swings. A control input moves it in octaves, frame by frame: +1 doubles
    /// it.
    pub rate: Param<Hz>,
}

/// The cells an app writes to move a [`Vibrato`] made [`synced`](Vibrato::synced); clones share
/// the cells.
#[derive(Clone, Debug)]
pub struct SyncedVibratoControls {
    /// As [`VibratoControls::centre`].
    pub centre: Param<Seconds>,
    /// As [`VibratoControls::swing`].
    pub swing: Param<Cents>,
    /// The beats of one cycle of the swing: 1 is a quarter note. A length that is not above zero
    /// and finite holds the sweep at the start of its first cycle with no depth.
    pub division: Param<BeatDuration>,
    /// The transport changes published after the node rendered their frame (`lost`), and the
    /// publications at another rate than the graph's, which the node did not follow
    /// (`refused`): [`SyncedTransport`](tutti_nodes_control::SyncedTransport).
    pub transport_losses: SharedCounter<Losses>,
}

/// A vibrato over tutti-dsp-time-varying-delay: the signal alone, delayed by a time that an
/// oscillator sweeps, so that its pitch swings, with no feedback.
///
/// A delay `d(t)` reads the input at the rate `1 - d'(t)`, so the sweep `centre + D sin(2 pi r t)`
/// swings the pitch between `1 +- 2 pi r D`, and the depth `D` is the one that gives the pitch
/// the peak rise `swing`: `D = (2^(swing / 1200) - 1) / (2 pi rate)` (the dsp's `Sweep::vibrato`).
/// The node therefore has a swing in cents where [`SweptDelay`](crate::SweptDelay) has a depth in
/// seconds, and no feedback, which makes it a type of its own. The channels share one oscillator
/// phase, because a swing that moved between channels would be a chorus.
///
/// The output is the delayed signal alone; a vibrato is wet only. The centre should be at least
/// the depth, or the bottom of the sweep is flat and the pitch at its peak distorted.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the centre control input, mono, an offset in seconds;
/// 3. audio input 2: the swing control input, mono, an offset in cents;
/// 4. audio input 3: the rate control input, mono, an offset in octaves;
/// 5. audio output 0: the delayed signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The line is built in `prepare` for 50 ms. The centre ranges over `0..=30` ms, the swing over
/// `0..=100` cents and the rate over `0..=20` Hz; a swing of zero or a rate of zero is a plain delay
/// at the centre. The depth of a swing at a slow rate is large (100 cents at 0.5 Hz is 19 ms), and
/// the dsp keeps the sweep inside the line, so under about 0.5 Hz a swing of 100 cents is less
/// than it says.
///
/// The delay is aimed at the three cells at every frame that is a multiple of [`GRID`], counted
/// from frame 0 of the graph's outputs, and the design is made again only when a cell moved. A
/// centre, or the depth of a swing and a rate, written to a cell moves at no more than the dsp's
/// `DELAY_SLEW`, an eighth of a frame of delay per frame; the oscillator itself is the effect and is
/// not limited.
///
/// A control input is read at every frame and added to its cell's value
/// ([`Control::modulation`](tutti_nodes_control::Control::modulation), the dsp's `VibratoSignals`):
/// it is never ramped. The depth of a frame is the one that the swing and the rate of that frame
/// give, so the pitch keeps the swing it is told while the rate moves, and the oscillator's phase at
/// a frame is the sum of the steps of the frames before it. A frame that is not finite moves
/// nothing.
///
/// # Tempo sync
///
/// A node made [`synced`](Self::synced) takes no rate: its cycle is
/// [`division`](SyncedVibratoControls::division) beats of the published transport, as the other
/// synced nodes of this crate have it. It has no rate cell and no rate control input, so its ports
/// are the signal, the centre and the swing inputs and the output. The oscillator follows the song
/// at the frames its output comes out at ([`Io::output_frame`]): a cycle starts on each line of the
/// transport's grid of that length, it is at the song's position at every frame (the dsp's
/// `follow`), and it stands while the transport is stopped. A seek, a loop wrap, a meter change that
/// moves the grid or a written length puts it on the new position with the dsp's `locate`, which
/// glides there with no step. The depth is the one that gives the swing at the rate the tempo makes of the length,
/// `tempo / (60 * division)` hertz: the tempo and the length are taken at the points of the control
/// grid, and the depth moves to a new one at no more than `DELAY_SLEW`, as a written swing does. A
/// stopped transport has the depth of the tempo where it stands. A publication wakes a skipped node,
/// and under a tempo map or a meter that changes, or a loop, the node is not skipped while the
/// transport plays.
///
/// # Latency, tail and idle
///
/// The latency is none: the sweep is the effect and not processing delay. The node reports idle
/// when the three control inputs and the signal are silent and the dsp's tail (`Vibrato::tail` to
/// `Idle::FLOOR`, 120 dB down) has run or the line is exactly at rest (`Vibrato::is_at_rest`),
/// whichever comes first. A write to a cell wakes a skipped node, which moves its oscillator on by
/// the frames skipped before it reads the cell, as [`SweptDelay`](crate::SweptDelay) does. The
/// oscillator is at phase 0 at frame 0 of the graph's outputs: a node first called past it takes
/// the frames before as skipped.
///
/// # The transport's rate
///
/// `prepare` refuses a transport that counts frames at another rate than the graph's
/// ([`TransportRateError`](crate::TransportRateError)), and one published later is counted in
/// [`transport_losses`](SyncedVibratoControls::transport_losses) and not followed. While it is, the swing runs on at the speed it
/// had, as it would if the tempo stayed, and it is put back on the song when a transport at the graph's rate is
/// published: the tone goes on with no step or stop.
///
/// Each change queued on the transport ([`Transport::next_change`]) is followed on its frame. One published after the
/// node rendered that frame is followed from the next one, a beat between them not given, and is counted in
/// [`transport_losses`](SyncedVibratoControls::transport_losses) as lost. So an app gives [`Machine::command`](tutti_timeline::Machine::command) the
/// first frame no node has rendered: the frames rendered, and the graph's output latency after them.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_delay::Vibrato;
/// use tutti_units::{Cents, Hz, Seconds};
///
/// let (mut vibrato, controls) = Vibrato::<f32>::new(
///     ChannelMap::STEREO,
///     Seconds::new(0.002),
///     Cents::new(50.0),
///     Hz::new(5.0),
/// );
/// controls.swing.store(Cents::new(30.0));
/// let (declaration, _processor) = prepare_alone(&mut vibrato, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 4);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Vibrato<F> {
    map: ChannelMap,
    centre: Param<Seconds>,
    swing: Param<Cents>,
    rate: Rate,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Vibrato<F> {
    /// A vibrato over `map` around `centre`, of the pitch swing `swing` at `rate`, and the cells
    /// that move them.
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

    /// A vibrato over `map` around `centre`, of the pitch swing `swing`, whose oscillator is locked
    /// to the song position of `transport`, a cycle every `division` beats, and the cells that move
    /// it.
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_graph_node::testing::prepare_alone;
    /// use tutti_graph_node::RenderConfig;
    /// use tutti_nodes_delay::tutti_timeline::Transport;
    /// use tutti_nodes_delay::{Publisher, Vibrato};
    /// use tutti_tempo::TempoMap;
    /// use tutti_units::{BeatDuration, Bpm, Cents, SampleRate, Samples, Seconds};
    ///
    /// let transport = Publisher::new(Transport::new(
    ///     TempoMap::constant(Bpm::new(120.0).unwrap()),
    ///     Default::default(),
    ///     SampleRate::HZ_48000,
    ///     Samples::new(512),
    /// ));
    /// let (mut vibrato, controls) = Vibrato::<f32>::synced(
    ///     ChannelMap::STEREO,
    ///     Seconds::new(0.005),
    ///     Cents::new(30.0),
    ///     &transport,
    ///     BeatDuration::new(0.25),
    /// );
    /// controls.division.store(BeatDuration::new(0.5));
    /// let (declaration, _processor) = prepare_alone(&mut vibrato, &RenderConfig::default())?;
    /// assert_eq!(declaration.audio_inputs().len(), 3);
    /// # Ok::<(), tutti_graph_node::PrepareError>(())
    /// ```
    #[must_use]
    pub fn synced(
        map: ChannelMap,
        centre: Seconds,
        swing: Cents,
        transport: &Publisher<Transport>,
        division: BeatDuration,
    ) -> (Self, SyncedVibratoControls) {
        let controls = SyncedVibratoControls {
            centre: Param::new(centre),
            swing: Param::new(swing),
            division: Param::new(division),
            transport_losses: SharedCounter::new(),
        };
        let node = Self {
            map,
            centre: controls.centre.clone(),
            swing: controls.swing.clone(),
            rate: Rate::Beats(
                transport.clone(),
                controls.division.clone(),
                controls.transport_losses.clone(),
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
            Offset::Linear,
            Seconds::ZERO..=MAX_CENTRE,
        );
        let swing = Control::declare(
            &mut ports,
            self.swing.clone(),
            Offset::Linear,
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
            Rate::Hertz(cell) => Control::declare(
                &mut ports,
                cell.clone(),
                Offset::Octaves,
                Hz::new(0.0)..=MAX_RATE,
            ),
            Rate::Beats(transport, division, transport_losses) => {
                let song = Song::new(transport, division.clone(), transport_losses.clone(), cx)
                    .map_err(PrepareError::failed)?;
                let out = ports.audio_output(self.map);
                // The first call takes the cells and the tempo at once, so the depth here is of no
                // rate.
                let designed = [centre.value(), swing.value(), 0.0];
                let delay = ModulatedDelay::new(&layout, &moving(designed, 0.0));
                ports.set_latency(delay.latency());
                let processor = SyncedVibratoProcessor {
                    delay,
                    designed: DesignedValues::new(designed),
                    aimed: designed,
                    speed: 0.0,
                    idle: Idle::new(Tail::Unknown),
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
        ports.set_latency(delay.latency());
        let processor = VibratoProcessor {
            delay,
            designed: DesignedValues::new(designed),
            idle: Idle::new(Tail::Unknown),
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
            Engine::reset,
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
                    if place.speed.to_bits() != speed.to_bits() {
                        *speed = place.speed;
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
            ModulatedDelay::reset,
        ) {
            io.report_idle();
        }
    }

    fn wakes(&mut self, first: Frame, frames: Samples) -> bool {
        self.song.wakes(first, frames) || self.stale
    }
}
