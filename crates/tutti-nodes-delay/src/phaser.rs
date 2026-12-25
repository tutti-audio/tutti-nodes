//! The phaser: a chain of all-pass sections whose break frequency an oscillator sweeps.

use crate::GRID;
use crate::sync::{Rate, Song};
use arc_lend::Publisher;
use core::marker::PhantomData;
use core::num::NonZeroUsize;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_time_varying_delay::{
    Phaser as Design, PhaserControls as DesignControls, PhaserLayout, SweepRange,
};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports, run_range};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_rt_metrics::SharedCounter;
use tutti_timeline::Transport;
use tutti_units::{BeatDuration, Feedback, Frame, Hz, Losses, Normalized, Phase, Samples, Tail};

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

/// The cells an app writes to move a [`Phaser`] made [`synced`](Phaser::synced); clones share the
/// cells.
#[derive(Clone, Debug)]
pub struct SyncedPhaserControls {
    /// The beats of one cycle of the sweep: 1 is a quarter note. A length that is not above zero
    /// and finite holds the sweep at the start of its first cycle.
    pub division: Param<BeatDuration>,
    /// As [`PhaserControls::depth`].
    pub depth: Param<Normalized>,
    /// As [`PhaserControls::feedback`].
    pub feedback: Param<Feedback>,
    /// The transport changes published after the node rendered their frame (`lost`), and the
    /// publications at another rate than the graph's, which the node did not follow
    /// (`refused`): [`SyncedTransport`](tutti_nodes_control::SyncedTransport).
    pub transport_losses: SharedCounter<Losses>,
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
/// The latency is none: the sweep is the effect. With the signal and the three control inputs
/// silent the node reports idle when the phaser's tail to 120 dB down has run (`Phaser::tail` at
/// `Idle::FLOOR`, finite at every feedback), clearing the chains in that call, or when every chain
/// is exactly at rest (`Phaser::is_at_rest`), clearing nothing, whichever comes first. With blocks
/// under [`GRID`] frames the node also waits for a point of the grid to aim at the cells again after
/// a control input moved the aim. A write to a cell wakes a skipped node
/// (`Processor::wakes`), which moves the oscillator and the ramps on by the frames skipped
/// (`Phaser::advance`), on the values it had, before it reads the cell: from that call on it plays
/// as a node called all along does, so a written rate applies from its own block. A node first
/// called past frame 0 of the graph's outputs takes its cells at once and the frames before it as
/// skipped.
///
/// # The transport's rate
///
/// `prepare` refuses a transport that counts frames at another rate than the graph's
/// ([`TransportRateError`](crate::TransportRateError)), and one published later is counted in
/// [`transport_losses`](SyncedPhaserControls::transport_losses) and not followed. While it is, the sweep runs on at the speed it
/// had, as it would if the tempo stayed, and it is put back on the song when a transport at the graph's rate is
/// published: the tone goes on with no step or stop.
///
/// Each change queued on the transport ([`Transport::next_change`]) is followed on its frame. One published after the
/// node rendered that frame is followed from the next one, a beat between them not given, and is counted in
/// [`transport_losses`](SyncedPhaserControls::transport_losses) as lost. So an app gives [`Machine::command`](tutti_timeline::Machine::command) the
/// first frame no node has rendered: the frames rendered, and the graph's output latency after them.
///
/// # Example
///
/// ```
/// use core::num::NonZeroUsize;
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_time_varying_delay::SweepRange;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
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
/// let (declaration, _processor) = prepare_alone(&mut phaser, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 4);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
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
            rate: Rate::Hertz(controls.rate.clone()),
            depth: controls.depth.clone(),
            feedback: controls.feedback.clone(),
            float: PhantomData,
        };
        (node, controls)
    }

    /// A phaser as [`new`](Self::new) builds one, whose oscillators are locked to the song position
    /// of `transport`, a cycle every `division` beats, and the cells that move it.
    ///
    /// ```
    /// use core::num::NonZeroUsize;
    /// use tutti_buffers::ChannelMap;
    /// use tutti_dsp_time_varying_delay::SweepRange;
    /// use tutti_graph_node::testing::prepare_alone;
    /// use tutti_graph_node::RenderConfig;
    /// use tutti_nodes_delay::tutti_timeline::Transport;
    /// use tutti_nodes_delay::{Phaser, Publisher};
    /// use tutti_tempo::TempoMap;
    /// use tutti_units::{BeatDuration, Bpm, SampleRate, Samples};
    ///
    /// let transport = Publisher::new(Transport::new(
    ///     TempoMap::constant(Bpm::new(120.0).unwrap()),
    ///     Default::default(),
    ///     SampleRate::HZ_48000,
    ///     Samples::new(512),
    /// ));
    /// let (mut phaser, controls) = Phaser::<f32>::synced(
    ///     ChannelMap::STEREO,
    ///     NonZeroUsize::new(4).unwrap(),
    ///     SweepRange::DEFAULT,
    ///     &transport,
    ///     BeatDuration::new(4.0),
    /// );
    /// controls.division.store(BeatDuration::new(8.0));
    /// let (declaration, _processor) = prepare_alone(&mut phaser, &RenderConfig::default())?;
    /// assert_eq!(declaration.audio_inputs().len(), 3);
    /// # Ok::<(), tutti_graph_node::PrepareError>(())
    /// ```
    #[must_use]
    pub fn synced(
        map: ChannelMap,
        stages: NonZeroUsize,
        range: SweepRange,
        transport: &Publisher<Transport>,
        division: BeatDuration,
    ) -> (Self, SyncedPhaserControls) {
        let start = DesignControls::DEFAULT;
        let controls = SyncedPhaserControls {
            division: Param::new(division),
            transport_losses: SharedCounter::new(),
            depth: Param::new(start.depth),
            feedback: Param::new(start.feedback),
        };
        let node = Self {
            map,
            stages,
            range,
            spread: Phase::START,
            rate: Rate::Beats(
                transport.clone(),
                controls.division.clone(),
                controls.transport_losses.clone(),
            ),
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
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let sweep = match &self.rate {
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
        let designed = [sweep.value(), depth.value(), feedback.value()];
        let phaser = Design::new(&layout, &aim(designed));
        ports.set_latency(phaser.latency());
        let processor = PhaserProcessor {
            phaser,
            designed: DesignedValues::new(designed),
            aimed: designed,
            idle: Idle::new(Tail::Unknown),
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
                        let values = [place.speed, depth, feedback];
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
            Design::reset,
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
