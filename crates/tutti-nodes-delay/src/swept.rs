//! The chorus and the flanger: a delay line read at a delay an oscillator sweeps.

use crate::GRID;
use crate::sync::{Rate, Song};
use arc_lend::Publisher;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_delay_line::{DelayTime, InterpolationMode};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_dsp_time_varying_delay::{
    ModulatedDelay, ModulatedDelayLayout, ModulatedDelaySignals, Sweep,
};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports, run_range};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_rt_metrics::SharedCounter;
use tutti_timeline::Transport;
use tutti_units::{BeatDuration, Feedback, Frame, Hz, Losses, Phase, Samples, Seconds, Tail};

/// The fastest sweep the rate control allows. The dsp holds the oscillator's step under half a
/// cycle a frame; a sweep is slow, and this is a node's limit and not the dsp's.
pub(crate) const MAX_RATE: Hz = Hz::new(20.0);

/// The cells an app writes to move a [`SweptDelay`]; clones share the cells.
///
/// The centre and the depth are clamped to `0..=longest` (the longest delay the node was built
/// with), the rate to `0..=20` Hz and the feedback to `0..=0.99` where the delay reads them; a cell
/// keeps what was written. What a control input adds is clamped by the delay: the centre and the
/// depth into the line, the feedback into `0..=0.99`, and the rate under half a cycle a frame.
#[derive(Clone, Debug)]
pub struct SweptDelayControls {
    /// The delay the sweep is centred on. A control input adds seconds, frame by frame.
    pub centre: Param<Seconds>,
    /// How far the delay moves either side of the centre, a time and not a fraction of it. A
    /// control input adds seconds, frame by frame.
    pub depth: Param<Seconds>,
    /// How fast the delay sweeps. A control input moves it in octaves, frame by frame: +1 doubles
    /// it.
    pub rate: Param<Hz>,
    /// How much of the delayed signal recirculates into the line. A control input adds to it, frame
    /// by frame.
    pub feedback: Param<Feedback>,
}

/// The numbers a [`synced`](SweptDelay::synced) swept delay starts at: a [`Sweep`] without its
/// rate, which a synced node does not have. The length of its cycle, in beats, is its rate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SyncedSweep {
    /// The delay the sweep is centred on.
    pub centre: Seconds,
    /// How far the delay moves either side of the centre.
    pub depth: Seconds,
    /// How much of the delayed signal recirculates into the line.
    pub feedback: Feedback,
}

impl SyncedSweep {
    /// The centre, the depth and the feedback of the dsp's `Sweep::CHORUS`.
    pub const CHORUS: Self = Self {
        centre: Sweep::CHORUS.centre,
        depth: Sweep::CHORUS.depth,
        feedback: Sweep::CHORUS.feedback,
    };

    /// The centre, the depth and the feedback of the dsp's `Sweep::FLANGER`.
    pub const FLANGER: Self = Self {
        centre: Sweep::FLANGER.centre,
        depth: Sweep::FLANGER.depth,
        feedback: Sweep::FLANGER.feedback,
    };
}

/// The cells an app writes to move a [`SweptDelay`] made [`synced`](SweptDelay::synced); clones
/// share the cells.
#[derive(Clone, Debug)]
pub struct SyncedSweptDelayControls {
    /// As [`SweptDelayControls::centre`].
    pub centre: Param<Seconds>,
    /// As [`SweptDelayControls::depth`].
    pub depth: Param<Seconds>,
    /// The beats of one cycle of the sweep: 1 is a quarter note. A length that is not above zero
    /// and finite holds the sweep at the start of its first cycle.
    pub division: Param<BeatDuration>,
    /// As [`SweptDelayControls::feedback`].
    pub feedback: Param<Feedback>,
    /// The transport changes published after the node rendered their frame (`lost`), and the
    /// publications at another rate than the graph's, which the node did not follow
    /// (`refused`): [`SyncedTransport`](tutti_nodes_control::SyncedTransport).
    pub transport_losses: SharedCounter<Losses>,
}

/// A delay line read at a delay that an oscillator sweeps, over tutti-dsp-time-varying-delay: a
/// chorus or a flanger, of a width chosen when it is built.
///
/// A chorus and a flanger are one structure with different numbers, so they are two constructors
/// of one type, [`chorus`](Self::chorus) and [`flanger`](Self::flanger), and [`new`](Self::new)
/// takes any numbers. The delay at frame `n` is `centre + depth * sin(2 pi (rate n / fs + c *
/// spread))` on channel `c`, with the oscillator at phase 0 at frame 0 of the graph's outputs.
///
/// The output is the delayed signal alone, the wet signal: the sum with the direct signal that
/// makes a chorus or a flanger is the graph's mix.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to the constructor;
/// 2. audio input 1: the centre control input, mono, an offset in seconds;
/// 3. audio input 2: the depth control input, mono, an offset in seconds;
/// 4. audio input 3: the rate control input, mono, an offset in octaves;
/// 5. audio input 4: the feedback control input, mono, an offset added to the feedback;
/// 6. audio output 0: the delayed signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The line is built in `prepare` for the `longest` delay the node was built with: the centre and
/// the depth each range over `0..=longest`, and a read past the line reads its end. The chorus
/// ([`chorus`](Self::chorus)) holds 50 ms and the flanger ([`flanger`](Self::flanger)) 10 ms.
///
/// The delay is aimed at the four cells at every frame that is a multiple of [`GRID`] (counted from
/// frame 0 of the graph's outputs, so the output does not depend on where the blocks were cut), and
/// the design is made again only when a cell moved. A centre or a depth written to a cell moves at
/// no more than the dsp's `DELAY_SLEW`, an eighth of a frame of delay per frame, because a delay
/// that moves bends the pitch it reads; the oscillator itself is the effect and is not limited. A
/// rate written to the cell keeps the oscillator's phase, and a feedback reaches its value in
/// [`GRID`] frames.
///
/// A control input is read at every frame and added to the value its cell has ramped to at that
/// frame ([`Control::modulation`](tutti_nodes_control::Control::modulation), the dsp's
/// `ModulatedDelaySignals`): it is never ramped, so a source at audio rate moves the read at audio
/// rate and a jump in the input is a jump of the delay. The oscillator's phase at a frame is the sum
/// of the steps of the frames before it. A frame that is not finite moves nothing.
///
/// # Latency, tail and idle
///
/// The latency is none: the sweep is the effect and not processing delay. With the signal and all
/// four control inputs silent the node reports idle when the dsp's tail (`ModulatedDelay::tail`
/// to `Idle::FLOOR`, 120 dB down) has run, clearing the line in that call, or when the line is
/// exactly at rest (`ModulatedDelay::is_at_rest`), clearing nothing, whichever comes first. The
/// figure is finite at every feedback. A cubic read past a feedback of 0.75 is limited by the dsp
/// so that the loop cannot grow, and its figure is several times that of a lower one, so there the
/// exact check reports first. What the line already carries was fed round at the feedback of then:
/// after the feedback is lowered, by its cell or by a control input that drove it, the figure stays
/// that of the higher one until the line is silent. The
/// oscillator runs with the frames: a write to a cell wakes a skipped node (`Processor::wakes`),
/// which moves the oscillator and the ramps on by the frames skipped (`ModulatedDelay::advance`),
/// on the values it had, before it reads the cell. From that call on it plays as a node called all
/// along does, so a written rate applies from its own block. A node first called past frame 0 of
/// the graph's outputs takes its cells at once and the frames before it as skipped, so its
/// oscillator is where it would be had the node been there from frame 0.
///
/// # The transport's rate
///
/// `prepare` refuses a transport that counts frames at another rate than the graph's
/// ([`TransportRateError`](crate::TransportRateError)), and one published later is counted in
/// [`transport_losses`](SyncedSweptDelayControls::transport_losses) and not followed. While it is, the sweep runs on at the speed
/// it had, as it would if the tempo stayed, and it is put back on the song when a transport at the graph's rate is
/// published: the tone goes on with no step or stop.
///
/// Each change queued on the transport ([`Transport::next_change`]) is followed on its frame. One published after the
/// node rendered that frame is followed from the next one, a beat between them not given, and is counted in
/// [`transport_losses`](SyncedSweptDelayControls::transport_losses) as lost. So an app gives [`Machine::command`](tutti_timeline::Machine::command) the
/// first frame no node has rendered: the frames rendered, and the graph's output latency after them.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_delay::SweptDelay;
/// use tutti_units::{Hz, Seconds};
///
/// let (mut chorus, controls) = SweptDelay::<f32>::chorus(ChannelMap::STEREO);
/// controls.rate.store(Hz::new(0.8));
/// controls.depth.store(Seconds::new(0.003));
/// let (declaration, _processor) = prepare_alone(&mut chorus, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 5);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct SweptDelay<F> {
    map: ChannelMap,
    longest: DelayTime,
    spread: Phase,
    centre: Param<Seconds>,
    depth: Param<Seconds>,
    rate: Rate,
    feedback: Param<Feedback>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> SweptDelay<F> {
    /// A swept delay over `map` that holds up to `longest`, at the numbers of `sweep`, whose
    /// channel `c` has its oscillator `c * spread` cycles ahead of channel 0's, and the cells that
    /// move them. The delay reads with a cubic Hermite interpolation.
    #[must_use]
    pub fn new(
        map: ChannelMap,
        longest: DelayTime,
        sweep: Sweep,
        spread: Phase,
    ) -> (Self, SweptDelayControls) {
        let controls = SweptDelayControls {
            centre: Param::new(sweep.centre),
            depth: Param::new(sweep.depth),
            rate: Param::new(sweep.rate),
            feedback: Param::new(sweep.feedback),
        };
        let node = Self {
            map,
            longest,
            spread,
            centre: controls.centre.clone(),
            depth: controls.depth.clone(),
            rate: Rate::Hertz(controls.rate.clone()),
            feedback: controls.feedback.clone(),
            float: PhantomData,
        };
        (node, controls)
    }

    /// A chorus over `map`: a line of 50 ms swept around 10 ms by 5 ms at 1 Hz with a feedback of
    /// 0.3 (the dsp's `Sweep::CHORUS`), the channels a quarter cycle apart.
    #[must_use]
    pub fn chorus(map: ChannelMap) -> (Self, SweptDelayControls) {
        const LONGEST: DelayTime = DelayTime::new(Seconds::new(0.05)).unwrap();
        const SPREAD: Phase = Phase::new(0.25).unwrap();
        Self::new(map, LONGEST, Sweep::CHORUS, SPREAD)
    }

    /// A flanger over `map`: a line of 10 ms swept around 1 ms by 0.9 ms at 0.5 Hz with a feedback
    /// of 0.7 (the dsp's `Sweep::FLANGER`), the channels half a cycle apart.
    #[must_use]
    pub fn flanger(map: ChannelMap) -> (Self, SweptDelayControls) {
        const LONGEST: DelayTime = DelayTime::new(Seconds::new(0.01)).unwrap();
        const SPREAD: Phase = Phase::new(0.5).unwrap();
        Self::new(map, LONGEST, Sweep::FLANGER, SPREAD)
    }

    /// A swept delay as [`new`](Self::new) builds one, whose oscillator is locked to the song
    /// position of `transport`, a cycle every `division` beats, and the cells that move it.
    ///
    /// Where a free node takes a rate in hertz, a synced node takes the length of a cycle, and
    /// that is its only rate: at a tempo of `bpm` the sweep goes `bpm / (60 * division)` cycles a
    /// second.
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_dsp_delay_line::DelayTime;
    /// use tutti_graph_node::testing::prepare_alone;
    /// use tutti_graph_node::RenderConfig;
    /// use tutti_nodes_delay::tutti_timeline::Transport;
    /// use tutti_nodes_delay::{Publisher, SweptDelay, SyncedSweep};
    /// use tutti_tempo::TempoMap;
    /// use tutti_units::{BeatDuration, Bpm, Phase, SampleRate, Samples, Seconds};
    ///
    /// let transport = Publisher::new(Transport::new(
    ///     TempoMap::constant(Bpm::new(120.0).unwrap()),
    ///     Default::default(),
    ///     SampleRate::HZ_48000,
    ///     Samples::new(512),
    /// ));
    /// let (mut chorus, controls) = SweptDelay::<f32>::synced(
    ///     ChannelMap::STEREO,
    ///     DelayTime::new(Seconds::new(0.05)).unwrap(),
    ///     SyncedSweep::CHORUS,
    ///     Phase::new(0.25).unwrap(),
    ///     &transport,
    ///     BeatDuration::new(2.0),
    /// );
    /// controls.division.store(BeatDuration::new(4.0));
    /// let (declaration, _processor) = prepare_alone(&mut chorus, &RenderConfig::default())?;
    /// assert_eq!(declaration.audio_inputs().len(), 4);
    /// # Ok::<(), tutti_graph_node::PrepareError>(())
    /// ```
    #[must_use]
    pub fn synced(
        map: ChannelMap,
        longest: DelayTime,
        sweep: SyncedSweep,
        spread: Phase,
        transport: &Publisher<Transport>,
        division: BeatDuration,
    ) -> (Self, SyncedSweptDelayControls) {
        let controls = SyncedSweptDelayControls {
            centre: Param::new(sweep.centre),
            depth: Param::new(sweep.depth),
            division: Param::new(division),
            transport_losses: SharedCounter::new(),
            feedback: Param::new(sweep.feedback),
        };
        let node = Self {
            map,
            longest,
            spread,
            centre: controls.centre.clone(),
            depth: controls.depth.clone(),
            rate: Rate::Beats(
                transport.clone(),
                controls.division.clone(),
                controls.transport_losses.clone(),
            ),
            feedback: controls.feedback.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The dsp sweep for the centre, the depth, the rate and the feedback, in that order. The dsp
/// clamps the centre and the depth into its line.
fn aim(values: [f64; 4]) -> Sweep {
    Sweep {
        centre: Seconds::new(values[0]),
        depth: Seconds::new(values[1]),
        rate: Hz::new(values[2]),
        feedback: Feedback::clamped(values[3]),
    }
}

impl<F: Float> Node<F> for SweptDelay<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let line = Seconds::ZERO..=self.longest.get();
        let centre = Control::declare(
            &mut ports,
            self.centre.clone(),
            Offset::Linear,
            line.clone(),
        );
        let depth = Control::declare(&mut ports, self.depth.clone(), Offset::Linear, line);
        let rate = match &self.rate {
            Rate::Hertz(cell) => Source::Cell(Control::declare(
                &mut ports,
                cell.clone(),
                Offset::Octaves,
                Hz::ZERO..=MAX_RATE,
            )),
            Rate::Beats(transport, division, transport_losses) => Source::Song(
                Song::new(transport, division.clone(), transport_losses.clone(), cx)
                    .map_err(PrepareError::failed)?,
            ),
        };
        let feedback = Control::declare(
            &mut ports,
            self.feedback.clone(),
            Offset::Linear,
            Feedback::NEUTRAL..=Feedback::MAX_STABLE,
        );
        let out = ports.audio_output(self.map);
        let designed = [
            centre.value(),
            depth.value(),
            rate.value(),
            feedback.value(),
        ];
        let layout = ModulatedDelayLayout::new(
            self.map.channels(),
            cx.config().sample_rate(),
            self.longest,
            Samples::new(GRID),
        )
        .with_spread(self.spread)
        .with_interpolation(InterpolationMode::CubicHermite);
        let delay = ModulatedDelay::new(&layout, &aim(designed));
        ports.set_latency(delay.latency());
        let processor = SweptDelayProcessor {
            delay,
            designed: DesignedValues::new(designed),
            aimed: designed,
            idle: Idle::new(Tail::Unknown),
            signal,
            centre,
            depth,
            rate,
            feedback,
            out,
        };
        Ok(ports.finish(processor))
    }
}

/// What the processor's sweep rate comes from.
enum Source {
    Cell(Control<Hz>),
    Song(Song),
}

impl Source {
    /// The rate with nothing on its input. A synced sweep's is the song's.
    fn value(&self) -> f64 {
        match self {
            Self::Cell(rate) => rate.value(),
            Self::Song(_) => 0.0,
        }
    }

    fn is_silent<F: Float>(&self, inputs: &tutti_graph_node::AudioInputs<'_, '_, F>) -> bool {
        match self {
            Self::Cell(rate) => rate.is_silent(inputs),
            Self::Song(_) => true,
        }
    }
}

struct SweptDelayProcessor<F: Float> {
    delay: ModulatedDelay<F>,
    designed: DesignedValues<4>,
    /// The centre, the depth, the speed and the feedback the delay is aimed at.
    aimed: [f64; 4],
    idle: Idle,
    signal: AudioInput,
    centre: Control<Seconds>,
    depth: Control<Seconds>,
    rate: Source,
    feedback: Control<Feedback>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for SweptDelayProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once: the frames before it run on them.
        let adding = self.idle.is_first_call() && first.get() > 0;
        if adding {
            let values = [
                self.centre.value(),
                self.depth.value(),
                self.rate.value(),
                self.feedback.value(),
            ];
            if self.designed.update(values) {
                self.aimed = values;
                self.delay.retarget(&aim(values));
            }
            self.delay.jump_to_target();
        }
        // The oscillator and the ramps run through the skipped frames before any cell is read, so a
        // woken node runs them on the values it had.
        let starting = self.idle.is_first_call();
        let skipped = self.idle.start_block(first, frames);
        self.delay.advance(skipped);
        let mut even = true;
        if let Source::Song(song) = &mut self.rate {
            song.advance(skipped);
            even = song.runs_evenly(first, frames);
            if starting {
                // A sweep that starts is where the song is, with no glide to it.
                self.delay.locate(song.cycles_at(first));
                self.delay.jump_to_target();
            }
        }
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.centre.is_silent(&inputs)
                && self.depth.is_silent(&inputs)
                && self.rate.is_silent(&inputs)
                && self.feedback.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                if cell.on_grid {
                    // A synced sweep's speed is the song's, which each frame gives.
                    let speed = match &self.rate {
                        Source::Cell(rate) => rate.value(),
                        Source::Song(_) => self.aimed[2],
                    };
                    let values = [
                        self.centre.value(),
                        self.depth.value(),
                        speed,
                        self.feedback.value(),
                    ];
                    if self.designed.update(values) {
                        self.aimed = values;
                        self.delay.retarget(&aim(values));
                    }
                }
                let (delay, designed, aimed, centre, depth, feedback) = (
                    &mut self.delay,
                    &mut self.designed,
                    &mut self.aimed,
                    &self.centre,
                    &self.depth,
                    &self.feedback,
                );
                match &mut self.rate {
                    Source::Cell(rate) => {
                        let signals = ModulatedDelaySignals {
                            centre: centre.modulation(&inputs, cell.range.clone()),
                            depth: depth.modulation(&inputs, cell.range.clone()),
                            rate: rate.modulation(&inputs, cell.range.clone()),
                            feedback: feedback.modulation(&inputs, cell.range.clone()),
                        };
                        run_range(&input, &mut output, cell.range, |block| {
                            delay.process(signals, block)
                        });
                    }
                    Source::Song(song) => song.play(first, &cell, |frame, place| {
                        // The sweep is where the song is at every frame, and glides to a place the
                        // song jumps to.
                        let [a, b, _, c] = *aimed;
                        let values = [a, b, place.speed, c];
                        if designed.update(values) {
                            *aimed = values;
                            delay.retarget(&aim(values));
                        }
                        if place.jumped {
                            delay.locate(place.cycles);
                        } else {
                            delay.follow(place.cycles);
                        }
                        let signals = ModulatedDelaySignals {
                            centre: centre.modulation(&inputs, frame.clone()),
                            depth: depth.modulation(&inputs, frame.clone()),
                            rate: Modulation {
                                law: Offset::Octaves,
                                frames: &[F::ZERO],
                            },
                            feedback: feedback.modulation(&inputs, frame.clone()),
                        };
                        run_range(&input, &mut output, frame, |block| {
                            delay.process(signals, block)
                        });
                    }),
                }
            }
        }
        if quiet {
            self.idle.set_tail(self.delay.tail(Idle::FLOOR));
        }
        if self.idle.rest_runner(
            quiet && even,
            frames,
            &mut self.delay,
            ModulatedDelay::is_at_rest,
            ModulatedDelay::reset,
        ) {
            io.report_idle();
        }
    }

    fn wakes(&mut self, first: Frame, frames: Samples) -> bool {
        match &mut self.rate {
            Source::Cell(_) => false,
            Source::Song(song) => song.wakes(first, frames),
        }
    }
}
