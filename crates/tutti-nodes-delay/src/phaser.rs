//! The phaser: a chain of all-pass sections whose break frequency an oscillator sweeps.

use crate::GRID;
use core::marker::PhantomData;
use core::num::NonZeroUsize;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_time_varying_delay::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_time_varying_delay::{
    Phaser as Design, PhaserControls as DesignControls, PhaserLayout, SweepRange,
};
use tutti_graph_controls::{Control, DesignedValues, Grid, LinearLaw, OctaveLaw, Ports, run_range};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_graph_transport::tempo_sync::{Rate, Song};
use tutti_graph_transport::{TransportReadings, TransportSource};
use tutti_param::{Controls, Param};
use tutti_units::{BeatDuration, Feedback, Frame, Hz, Normalized, Phase, Samples, Tail};

/// The fastest sweep the rate control allows.
const MAX_RATE: Hz = Hz::new(20.0);

/// The knobs of a [`Phaser`]: rate, depth and feedback.
///
/// Clones are the same knobs. A knob keeps what you wrote. The node limits it, after adding the
/// control input, when it reads it.
#[derive(Clone, Debug, Controls)]
pub struct PhaserControls {
    /// How many times a second the notches sweep up and down, from 0 to 20 Hz.
    ///
    /// The control input moves it in octaves: +1 doubles it.
    pub rate: Param<Hz>,
    /// How much of the frequency range the sweep covers: 1 all of it, 0 none, at the bottom.
    ///
    /// The control input adds to it.
    pub depth: Param<Normalized>,
    /// How much of the output goes back into the input, from 0 to 0.99. More makes the notches
    /// sharper.
    ///
    /// The control input adds to it.
    pub feedback: Param<Feedback>,
}

/// The knobs of a [`Phaser`] made with [`synced`](Phaser::synced).
///
/// Clones are the same knobs.
#[derive(Clone, Debug, Controls)]
pub struct SyncedPhaserControls {
    /// The length of one cycle of the sweep in beats: 1 is a quarter note.
    ///
    /// A length that is not above zero and finite holds the sweep at the start of its first cycle.
    pub division: Param<BeatDuration>,
    /// How much of the range the sweep covers, as [`PhaserControls::depth`].
    pub depth: Param<Normalized>,
    /// How much of the output goes back, as [`PhaserControls::feedback`].
    pub feedback: Param<Feedback>,
    /// What the node reports about its transport.
    #[controls(skip)]
    pub readings: TransportReadings,
}

/// A phaser: a swirling sound made by notches that sweep up and down the spectrum.
///
/// The signal passes through a chain of *all-pass* filters. Such a filter keeps every frequency as
/// loud as it was and only shifts its timing. Mixed with the original in the graph, some
/// frequencies cancel, and a slow wave moves those notches.
///
/// The output is the chain's alone, so on its own a phaser is barely audible.
///
/// # Examples
///
/// An all-pass chain keeps the level of a steady signal. Feedback of one half doubles it, as
/// `1 / (1 - feedback)`:
///
/// ```
/// use core::num::NonZeroUsize;
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_time_varying_delay::SweepRange;
/// use tutti_nodes_delay::Phaser;
/// use tutti_units::Normalized;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let stages = NonZeroUsize::new(4).unwrap();
/// let (mut phaser, knobs) =
///     Phaser::<f32>::new(ChannelMap::MONO, stages, SweepRange::DEFAULT);
/// knobs.depth.store(Normalized::NEUTRAL); // hold the notches still
///
/// let mut rig = NodeRig::prepare(&mut phaser, RenderConfig::default())?;
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<4>()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// for block in 0..8 {
///     rig.audio_input_mut(signal).plane_mut(0).fill(0.25);
///     # let start = OutputFrame::new(Frame::new(block * 512), Alignment::ZERO, Arrival::ZERO);
///     rig.run(Samples::new(512), start)?;
/// }
///
/// // The feedback starts at one half.
/// assert!((rig.audio_output(out).plane(0)[511] - 0.5).abs() < 1e-3);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to the constructor |
/// | audio input 1 | the rate control input, mono: octaves to move (not on a synced node) |
/// | audio input 2 | the depth control input, mono: what to add |
/// | audio input 3 | the feedback control input, mono: what to add |
/// | audio output 0 | the chain's output, with the signal's channels |
///
/// # Choosing the settings
///
/// The number of stages and the frequency range are chosen when the node is built. `N` stages mixed
/// with the original give `N / 2` notches, rounded down. The top of the range is kept at 0.9 of
/// half the sample rate or below.
///
/// The node looks at its controls, inputs included, every 16 frames. The depth and the feedback
/// reach a new value in 16 frames. A new rate keeps the sweep where it is in its cycle.
///
/// # Algorithm
///
/// Each stage is a first-order all-pass, `(c + z⁻¹) / (1 + c z⁻¹)`, in an orthogonal form that
/// stays lossless while `c` moves. So the sweep and the feedback cannot overflow.
///
/// A stage's phase falls from 0 at 0 Hz to half a turn at half the sample rate, and is a quarter
/// turn at its break frequency. The notches are where the chain's phase is an odd number of half
/// turns: `tan(π f / fs) = tan(π f_break / fs) * tan((2m + 1) π / 2N)`. Two stages put their one
/// notch at the break frequency.
///
/// At frame `n` the break frequency of channel `c` is
/// `min + (max - min) * depth * (1 + sin(2π (rate * n / fs + c * spread))) / 2`.
///
/// # Latency, tail and idle
///
/// The node has no latency: the sweep is the effect. It rests once every input is silent and the
/// chain is 120 dB down, or exactly empty. See [Resting and skipping](crate#resting-and-skipping).
#[derive(Debug)]
pub struct Phaser<F> {
    map: ChannelMap,
    stages: NonZeroUsize,
    range: SweepRange,
    spread: Phase,
    rate: Rate,
    depth: Param<Normalized>,
    feedback: Param<Feedback>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Phaser<F> {
    /// Creates a phaser of `stages` all-pass filters sweeping `range`, and its knobs.
    ///
    /// It starts gently: 0.3 Hz, half depth, half feedback. All channels sweep together; see
    /// [`with_spread`](Self::with_spread).
    ///
    /// # Examples
    ///
    /// ```
    /// use core::num::NonZeroUsize;
    /// use tutti_buffers::ChannelMap;
    /// use tutti_dsp_time_varying_delay::SweepRange;
    /// use tutti_nodes_delay::Phaser;
    /// use tutti_units::Hz;
    ///
    /// let stages = NonZeroUsize::new(4).unwrap();
    /// let (_node, knobs) = Phaser::<f32>::new(ChannelMap::MONO, stages, SweepRange::DEFAULT);
    /// knobs.rate.store(Hz::new(0.5)); // once every two seconds
    /// assert_eq!(knobs.rate.load(), Hz::new(0.5));
    /// ```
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
            rate: Rate::Hertz(controls.rate.clone()),
            depth: controls.depth.clone(),
            feedback: controls.feedback.clone(),
            float: PhantomData,
        };
        (node, controls)
    }

    /// Creates a phaser locked to a song, one sweep every `division` beats, and its knobs.
    ///
    /// The sweep stands still while the transport is stopped, and glides when the song jumps.
    ///
    /// # Examples
    ///
    /// A sweep every two bars of 4/4, eight beats:
    ///
    /// ```
    /// use core::num::NonZeroUsize;
    /// use tutti_buffers::ChannelMap;
    /// use tutti_dsp_time_varying_delay::SweepRange;
    /// use tutti_nodes_delay::tutti_timeline::Transport;
    /// use tutti_nodes_delay::{Phaser, TransportPublisher};
    /// use tutti_tempo::TempoMap;
    /// use tutti_units::{BeatDuration, Bpm, SampleRate, Samples};
    ///
    /// let transport = TransportPublisher::new(Transport::new(
    ///     TempoMap::constant(Bpm::new(120.0).unwrap()),
    ///     Default::default(),
    ///     SampleRate::HZ_48000,
    ///     Samples::new(512),
    /// ));
    /// let stages = NonZeroUsize::new(4).unwrap();
    /// let (_node, knobs) = Phaser::<f32>::synced(
    ///     ChannelMap::STEREO,
    ///     stages,
    ///     SweepRange::DEFAULT,
    ///     &transport,
    ///     BeatDuration::new(8.0),
    /// );
    /// assert_eq!(knobs.division.load(), BeatDuration::new(8.0));
    /// ```
    #[must_use]
    pub fn synced(
        map: ChannelMap,
        stages: NonZeroUsize,
        range: SweepRange,
        transport: impl Into<TransportSource>,
        division: BeatDuration,
    ) -> (Self, SyncedPhaserControls) {
        let (transport_losses, readings) = TransportReadings::new();
        let start = DesignControls::DEFAULT;
        let controls = SyncedPhaserControls {
            division: Param::new(division),
            readings,
            depth: Param::new(start.depth),
            feedback: Param::new(start.feedback),
        };
        let node = Self {
            map,
            stages,
            range,
            spread: Phase::START,
            rate: Rate::Beats(
                transport.into(),
                controls.division.clone(),
                transport_losses,
            ),
            depth: controls.depth.clone(),
            feedback: controls.feedback.clone(),
            float: PhantomData,
        };
        (node, controls)
    }

    /// Sets each channel's sweep `spread` cycles ahead of the one before.
    ///
    /// A quarter cycle makes a stereo phaser sound wide.
    ///
    /// # Examples
    ///
    /// ```
    /// use core::num::NonZeroUsize;
    /// use tutti_buffers::ChannelMap;
    /// use tutti_dsp_time_varying_delay::SweepRange;
    /// use tutti_nodes_delay::Phaser;
    /// use tutti_units::Phase;
    ///
    /// let stages = NonZeroUsize::new(4).unwrap();
    /// let (node, _knobs) = Phaser::<f32>::new(ChannelMap::STEREO, stages, SweepRange::DEFAULT);
    /// let wide = node.with_spread(Phase::new(0.25).unwrap());
    /// # let _ = wide;
    /// ```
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
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let sweep = match &self.rate {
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
        let depth = Control::declare(
            &mut ports,
            self.depth.clone(),
            LinearLaw,
            Normalized::NEUTRAL..=Normalized::MAX,
        );
        let feedback = Control::declare(
            &mut ports,
            self.feedback.clone(),
            LinearLaw,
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
        let designed = [sweep.value(), depth.value(), feedback.value()];
        let phaser = Design::new(&layout, &aim(designed));
        let latency = phaser.latency();
        ports.set_latency(latency);
        let processor = PhaserProcessor {
            phaser,
            designed: DesignedValues::new(designed),
            aimed: designed,
            idle: Idle::new(latency, Tail::Unknown),
            signal,
            rate: sweep,
            depth,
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

struct PhaserProcessor<F: Float> {
    phaser: Design<F>,
    designed: DesignedValues<3>,
    /// The speed, the depth and the feedback the phaser is aimed at.
    aimed: [f64; 3],
    idle: Idle,
    signal: AudioInput,
    rate: Source,
    depth: Control<Normalized>,
    feedback: Control<Feedback>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for PhaserProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once: the frames before it run on them.
        let adding = self.idle.is_first_call() && first.get() > 0;
        if adding {
            let values = [self.rate.value(), self.depth.value(), self.feedback.value()];
            if self.designed.update(values) {
                self.aimed = values;
                self.phaser.retarget(&aim(values));
            }
            self.phaser.jump_to_target();
        }
        // The oscillator and the ramps run through the skipped frames before any cell is read, so a
        // woken node runs them on the values it had.
        let starting = self.idle.is_first_call();
        let skipped = self.idle.start_block(first, frames);
        self.phaser.advance(skipped);
        let mut even = true;
        if let Source::Song(song) = &mut self.rate {
            song.advance(skipped);
            even = song.runs_evenly(first, frames);
            if starting {
                // A sweep that starts is where the song is, with no glide to it.
                self.phaser.locate(song.cycles_at(first));
                self.phaser.jump_to_target();
            }
        }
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
                if cell.on_grid {
                    // A synced sweep's speed is the song's, which each frame gives.
                    let speed = match &self.rate {
                        Source::Cell(rate) => rate.value_at(&inputs, start),
                        Source::Song(_) => self.aimed[0],
                    };
                    let values = [
                        speed,
                        self.depth.value_at(&inputs, start),
                        self.feedback.value_at(&inputs, start),
                    ];
                    if self.designed.update(values) {
                        self.aimed = values;
                        self.phaser.retarget(&aim(values));
                    }
                }
                let (phaser, designed, aimed) =
                    (&mut self.phaser, &mut self.designed, &mut self.aimed);
                match &mut self.rate {
                    Source::Cell(_) => {
                        run_range(&input, &mut output, cell.range, |block| {
                            phaser.process(block)
                        });
                    }
                    Source::Song(song) => song.play(first, &cell, |frame, place| {
                        // The sweep is where the song is at every frame, and glides to a place the
                        // song jumps to.
                        let [_, depth, feedback] = *aimed;
                        let values = [place.speed.get(), depth, feedback];
                        if designed.update(values) {
                            *aimed = values;
                            phaser.retarget(&aim(values));
                        }
                        if place.jumped {
                            phaser.locate(place.cycles);
                        } else {
                            phaser.follow(place.cycles);
                        }
                        run_range(&input, &mut output, frame, |block| phaser.process(block));
                    }),
                }
            }
        }
        if quiet {
            self.idle.set_tail(self.phaser.tail(Idle::FLOOR));
            // A block with no point of the grid leaves the aim where the control inputs last took
            // it, which skipped frames would run at: the report waits for the aim at the cells.
            let speed = match &self.rate {
                Source::Cell(rate) => rate.value(),
                Source::Song(_) => self.aimed[0],
            };
            let cells = [speed, self.depth.value(), self.feedback.value()];
            self.idle
                .set_ramping(self.designed != DesignedValues::new(cells));
        }
        if self.idle.rest_runner(
            quiet && even,
            frames,
            &mut self.phaser,
            Design::is_at_rest,
            // A reset would end a glide.
            |phaser| {
                if !StatefulProcessor::is_ramping(phaser) {
                    phaser.reset();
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
