//! The chorus and the flanger: a delay line read at a delay an oscillator sweeps.

use crate::GRID;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_delay_line::{DelayTime, InterpolationMode};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_dsp_time_varying_delay::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_time_varying_delay::{
    ModulatedDelay, ModulatedDelayLayout, ModulatedDelaySignals, Sweep,
};
use tutti_graph_controls::{Control, DesignedValues, Grid, LinearLaw, OctaveLaw, Ports, run_range};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_graph_transport::tempo_sync::{Rate, Song};
use tutti_graph_transport::{TransportReadings, TransportSource};
use tutti_param::{Controls, Param};
use tutti_units::{BeatDuration, Feedback, Frame, Hz, Phase, Samples, Seconds, Tail};

/// The fastest sweep the rate control allows. The dsp holds the oscillator's step under half a
/// cycle a frame; a sweep is slow, and this is a node's limit and not the dsp's.
pub(crate) const MAX_RATE: Hz = Hz::new(20.0);

/// The knobs of a [`SweptDelay`]: centre, depth, rate and feedback.
///
/// Clones are the same knobs. A knob keeps what you wrote, and the node limits it when it reads it.
/// What a control input adds is limited too.
#[derive(Clone, Debug, Controls)]
pub struct SweptDelayControls {
    /// The delay the sweep moves around, from 0 to the node's longest delay.
    ///
    /// The control input adds seconds.
    pub centre: Param<Seconds>,
    /// How far the delay moves either side of the centre, as a time, from 0 to the longest delay.
    ///
    /// The control input adds seconds.
    pub depth: Param<Seconds>,
    /// How many times a second the delay goes round, from 0 to 20 Hz.
    ///
    /// The control input moves it in octaves: +1 doubles it.
    pub rate: Param<Hz>,
    /// How much of the delayed signal goes back into the delay, from 0 to 0.99.
    ///
    /// The control input adds to it.
    pub feedback: Param<Feedback>,
}

/// The starting settings of a synced [`SweptDelay`]: centre, depth and feedback.
///
/// It has no rate. A synced sweep's rate is the length of its cycle in beats.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SyncedSweep {
    /// The delay the sweep moves around.
    pub centre: Seconds,
    /// How far the delay moves either side of the centre.
    pub depth: Seconds,
    /// How much of the delayed signal goes back into the delay.
    pub feedback: Feedback,
}

impl SyncedSweep {
    /// A chorus: 10 ms swept by 5 ms, feedback 0.3.
    ///
    /// The numbers are those of `Sweep::CHORUS` in `tutti-dsp-time-varying-delay`.
    pub const CHORUS: Self = Self {
        centre: Sweep::CHORUS.centre,
        depth: Sweep::CHORUS.depth,
        feedback: Sweep::CHORUS.feedback,
    };

    /// A flanger: 1 ms swept by 0.9 ms, feedback 0.7.
    ///
    /// The numbers are those of `Sweep::FLANGER` in `tutti-dsp-time-varying-delay`.
    pub const FLANGER: Self = Self {
        centre: Sweep::FLANGER.centre,
        depth: Sweep::FLANGER.depth,
        feedback: Sweep::FLANGER.feedback,
    };
}

/// The knobs of a [`SweptDelay`] made with [`synced`](SweptDelay::synced).
///
/// Clones are the same knobs.
#[derive(Clone, Debug, Controls)]
pub struct SyncedSweptDelayControls {
    /// The delay the sweep moves around, as [`SweptDelayControls::centre`].
    pub centre: Param<Seconds>,
    /// How far the delay moves, as [`SweptDelayControls::depth`].
    pub depth: Param<Seconds>,
    /// The length of one cycle of the sweep in beats: 1 is a quarter note.
    ///
    /// A length that is not above zero and finite holds the sweep at the start of its first cycle.
    pub division: Param<BeatDuration>,
    /// How much of the delayed signal goes back, as [`SweptDelayControls::feedback`].
    pub feedback: Param<Feedback>,
    /// What the node reports about its transport.
    #[controls(skip)]
    pub readings: TransportReadings,
}

/// A chorus or a flanger: a short delay that a slow wave keeps longer and shorter.
///
/// A delay that moves bends the pitch of the copy a little. Mixed with the original, a delay around
/// 10 ms sounds like a second player (chorus). Around 1 ms it sounds like a jet passing (flanger).
/// The two are one machine with different numbers: see [`chorus`](Self::chorus) and
/// [`flanger`](Self::flanger), or give your own to [`new`](Self::new).
///
/// The output is the delayed copy alone. Mix it with the original in the graph.
///
/// # Examples
///
/// A chorus on a steady signal, with its feedback off. Nothing comes out until the delay, between 5
/// and 15 ms, has passed:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_delay::SweptDelay;
/// use tutti_units::Feedback;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut chorus, knobs) = SweptDelay::<f32>::chorus(ChannelMap::MONO);
/// knobs.feedback.store(Feedback::NEUTRAL);
///
/// let mut rig = NodeRig::prepare(&mut chorus, RenderConfig::default())?;
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<5>()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0).fill(1.0);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(512), start)?;
///
/// let heard = rig.audio_output(out).plane(0);
/// assert!(heard[..240].iter().all(|&y| y == 0.0));
/// assert!((heard[511] - 1.0).abs() < 1e-3);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to the constructor |
/// | audio input 1 | the centre control input, mono: seconds to add |
/// | audio input 2 | the depth control input, mono: seconds to add |
/// | audio input 3 | the rate control input, mono: octaves to move (not on a synced node) |
/// | audio input 4 | the feedback control input, mono: what to add |
/// | audio output 0 | the delayed signal, with the signal's channels |
///
/// A synced node has no rate input, so it has one input fewer.
///
/// # How long the delay can be
///
/// The longest delay is chosen when the node is built: 50 ms for [`chorus`](Self::chorus), 10 ms
/// for [`flanger`](Self::flanger). The centre and the depth each go up to it, and a read past it
/// reads its end.
///
/// The delay is read between samples with a cubic (Hermite) curve.
///
/// # Changing the settings
///
/// A new centre or depth glides, by at most an eighth of a frame of delay for each frame. A new
/// feedback arrives in 16 frames. A new rate keeps the LFO where it is in its cycle.
///
/// The control inputs are not glided. A fast signal there moves the delay as fast, and a jump there
/// is a jump of the delay.
///
/// # The wave
///
/// At frame `n` of the graph's output, channel `c` is delayed by
/// `centre + depth * sin(2π (rate * n / fs + c * spread))`, where `fs` is the sample rate. The wave
/// starts at frame 0 of the graph, also for a node added later.
///
/// # Latency, tail and idle
///
/// The node has no latency: the sweep is the effect. It rests once every input is silent and what
/// feeds back is 120 dB down, or once nothing at all is left in it. See
/// [Resting and skipping](crate#resting-and-skipping).
///
/// After the feedback is lowered the tail stays the longer one until the delay is silent. Above a
/// feedback of 0.75 the delay is limited so that it cannot grow.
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
    /// Creates a swept delay with the settings of `sweep`, and its knobs.
    ///
    /// `longest` is the longest delay it can reach. `spread` sets each channel's wave that many
    /// cycles ahead of the one before, which makes a stereo effect wide.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_dsp_delay_line::DelayTime;
    /// use tutti_dsp_time_varying_delay::Sweep;
    /// use tutti_nodes_delay::SweptDelay;
    /// use tutti_units::{Phase, Seconds};
    ///
    /// // A chorus with room for 100 ms, left and right a quarter cycle apart.
    /// let (_node, knobs) = SweptDelay::<f32>::new(
    ///     ChannelMap::STEREO,
    ///     DelayTime::new(Seconds::new(0.1)).unwrap(),
    ///     Sweep::CHORUS,
    ///     Phase::new(0.25).unwrap(),
    /// );
    /// assert_eq!(knobs.centre.load(), Sweep::CHORUS.centre);
    /// ```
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

    /// Creates a chorus, and its knobs.
    ///
    /// It sweeps 10 ms by 5 ms once a second, with a feedback of 0.3, and its channels are a
    /// quarter cycle apart.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_delay::SweptDelay;
    /// use tutti_units::Seconds;
    ///
    /// let (_node, knobs) = SweptDelay::<f32>::chorus(ChannelMap::STEREO);
    /// assert_eq!(knobs.centre.load(), Seconds::new(0.01));
    /// ```
    #[must_use]
    pub fn chorus(map: ChannelMap) -> (Self, SweptDelayControls) {
        const LONGEST: DelayTime = DelayTime::new(Seconds::new(0.05)).unwrap();
        const SPREAD: Phase = Phase::new(0.25).unwrap();
        Self::new(map, LONGEST, Sweep::CHORUS, SPREAD)
    }

    /// Creates a flanger, and its knobs.
    ///
    /// It sweeps 1 ms by 0.9 ms once every two seconds, with a feedback of 0.7, and its channels
    /// are half a cycle apart.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_delay::SweptDelay;
    /// use tutti_units::Seconds;
    ///
    /// let (_node, knobs) = SweptDelay::<f32>::flanger(ChannelMap::STEREO);
    /// assert_eq!(knobs.centre.load(), Seconds::new(0.001));
    /// ```
    #[must_use]
    pub fn flanger(map: ChannelMap) -> (Self, SweptDelayControls) {
        const LONGEST: DelayTime = DelayTime::new(Seconds::new(0.01)).unwrap();
        const SPREAD: Phase = Phase::new(0.5).unwrap();
        Self::new(map, LONGEST, Sweep::FLANGER, SPREAD)
    }

    /// Creates a swept delay locked to a song, one cycle every `division` beats, and its knobs.
    ///
    /// The other arguments are those of [`new`](Self::new). The sweep is where the song says it is
    /// at every frame, so it stands still while the transport is stopped. A jump of the song
    /// glides.
    ///
    /// # Examples
    ///
    /// A chorus that goes round once a bar of 4/4, four beats:
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_dsp_delay_line::DelayTime;
    /// use tutti_nodes_delay::tutti_timeline::Transport;
    /// use tutti_nodes_delay::{TransportPublisher, SweptDelay, SyncedSweep};
    /// use tutti_tempo::TempoMap;
    /// use tutti_units::{BeatDuration, Bpm, Phase, SampleRate, Samples, Seconds};
    ///
    /// let transport = TransportPublisher::new(Transport::new(
    ///     TempoMap::constant(Bpm::new(120.0).unwrap()),
    ///     Default::default(),
    ///     SampleRate::HZ_48000,
    ///     Samples::new(512),
    /// ));
    /// let (_node, knobs) = SweptDelay::<f32>::synced(
    ///     ChannelMap::STEREO,
    ///     DelayTime::new(Seconds::new(0.05)).unwrap(),
    ///     SyncedSweep::CHORUS,
    ///     Phase::new(0.25).unwrap(),
    ///     &transport,
    ///     BeatDuration::new(4.0),
    /// );
    /// assert_eq!(knobs.division.load(), BeatDuration::new(4.0));
    /// ```
    #[must_use]
    pub fn synced(
        map: ChannelMap,
        longest: DelayTime,
        sweep: SyncedSweep,
        spread: Phase,
        transport: impl Into<TransportSource>,
        division: BeatDuration,
    ) -> (Self, SyncedSweptDelayControls) {
        let (transport_losses, readings) = TransportReadings::new();
        let controls = SyncedSweptDelayControls {
            centre: Param::new(sweep.centre),
            depth: Param::new(sweep.depth),
            division: Param::new(division),
            readings,
            feedback: Param::new(sweep.feedback),
        };
        let node = Self {
            map,
            longest,
            spread,
            centre: controls.centre.clone(),
            depth: controls.depth.clone(),
            rate: Rate::Beats(
                transport.into(),
                controls.division.clone(),
                transport_losses,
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
        let centre = Control::declare(&mut ports, self.centre.clone(), LinearLaw, line.clone());
        let depth = Control::declare(&mut ports, self.depth.clone(), LinearLaw, line);
        let rate = match &self.rate {
            Rate::Hertz(cell) => Source::Cell(Control::declare(
                &mut ports,
                cell.clone(),
                OctaveLaw,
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
            LinearLaw,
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
        let latency = delay.latency();
        ports.set_latency(latency);
        let processor = SweptDelayProcessor {
            delay,
            designed: DesignedValues::new(designed),
            aimed: designed,
            idle: Idle::new(latency, Tail::Unknown),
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
                        let values = [a, b, place.speed.get(), c];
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
        match &mut self.rate {
            Source::Cell(_) => false,
            Source::Song(song) => song.wakes(first, frames),
        }
    }
}
