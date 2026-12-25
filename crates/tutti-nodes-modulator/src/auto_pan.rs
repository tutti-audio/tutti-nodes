//! The auto-pan node.

use crate::sync::{Rate, Song};
use crate::{GRID, nyquist};
use arc_lend::Publisher;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_dsp_modulator as dsp;
use tutti_dsp_oscillator::LfoWave;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports, run_range};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_rt_metrics::SharedCounter;
use tutti_timeline::Transport;
use tutti_units::{BeatDuration, Bipolar, Frame, Hz, Losses, Samples, Tail};

/// The cells an app writes to move an [`AutoPan`]; clones share the cells.
///
/// The rate is clamped to plus or minus half the sample rate it is prepared for and the depth to
/// `-1..=1`, where the effect reads them, after the control input has moved them; a cell keeps what
/// was written.
#[derive(Clone, Debug)]
pub struct AutoPanControls {
    /// How fast the position sweeps; a negative rate runs the wave backwards. A control input moves
    /// it in octaves: +1 doubles it.
    pub rate: Param<Hz>,
    /// How far the position travels either side of the centre: 0 none, 1 from hard left to hard
    /// right, and a negative depth sweeps the opposite way. A control input adds to it.
    pub depth: Param<Bipolar>,
}

/// The cells an app writes to move an [`AutoPan`] made [`synced`](AutoPan::synced); clones share the
/// cells.
#[derive(Clone, Debug)]
pub struct SyncedAutoPanControls {
    /// The beats of one cycle: 1 is a quarter note. A length that is not above zero and finite
    /// holds the wave at the start of its first cycle.
    pub division: Param<BeatDuration>,
    /// As [`AutoPanControls::depth`].
    pub depth: Param<Bipolar>,
    /// The transport changes published after the node rendered their frame (`lost`), and the
    /// publications at another rate than the graph's, which the node did not follow
    /// (`refused`): [`SyncedTransport`](tutti_nodes_control::SyncedTransport).
    pub transport_losses: SharedCounter<Losses>,
}

/// An auto-pan over tutti-dsp-modulator: a stereo pair placed between left and right by an LFO, of
/// a wave chosen when it is built.
///
/// The position is `p = depth * u` for the wave `u` in `-1..=1` at a frame, and the left channel is
/// scaled by `cos(pi/4 (1 + p))` and the right by `sin(pi/4 (1 + p))`: the equal-power law of the
/// MIDI Default Pan Formula (RP-036). The squares of the two gains sum to 1 at every position, so
/// a source in both channels keeps its power across the sweep, and each side is `sqrt(1/2)`, -3 dB,
/// at the centre. Position -1 is hard left and 1 is hard right. The sine and the triangle are at
/// the centre at frame 0 of the graph's outputs, where the wave starts wherever the node was added.
/// The output is the panned signal alone.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the stereo signal, left then right;
/// 2. audio input 1: the rate control input, mono, an offset in octaves;
/// 3. audio input 2: the depth control input, mono, an offset added to the depth;
/// 4. audio output 0: the panned signal, stereo.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// Read as the controls of [`Tremolo`](crate::Tremolo) are: the cells aimed at every frame that is
/// a multiple of [`GRID`], with the depth reaching a new value in a line over [`GRID`] frames and
/// the wave keeping its phase when the rate moves, and each control input added at every frame
/// (`AutoPanSignals`).
///
/// # Latency, tail and idle
///
/// The latency is none and the tail is none. The node reports idle in the first call whose
/// signal and control inputs are all silent. A write to a cell wakes it, and it moves its wave and
/// depth ramp on by the frames skipped before it reads the cell, as [`Tremolo`](crate::Tremolo)
/// does (`AutoPan::advance`).
///
/// # The transport's rate
///
/// `prepare` refuses a transport that counts frames at another rate than the graph's
/// ([`TransportRateError`](crate::TransportRateError)), and one published later is counted in
/// [`transport_losses`](SyncedAutoPanControls::transport_losses) and not followed. While it is, the wave runs on at the speed it
/// had, as it would if the tempo stayed, and it is put back on the song when a transport at the graph's rate is
/// published: the tone goes on with no step or stop.
///
/// Each change queued on the transport ([`Transport::next_change`]) is followed on its frame. One published after the
/// node rendered that frame is followed from the next one, a beat between them not given, and is counted in
/// [`transport_losses`](SyncedAutoPanControls::transport_losses) as lost. So an app gives [`Machine::command`](tutti_timeline::Machine::command) the
/// first frame no node has rendered: the frames rendered, and the graph's output latency after them.
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_modulator::{AutoPan, LfoWave};
/// use tutti_units::{Bipolar, Hz};
///
/// let (mut pan, controls) = AutoPan::<f32>::new(LfoWave::Sine, Hz::new(1.0), Bipolar::MAX);
/// controls.rate.store(Hz::new(0.25));
/// let (declaration, _processor) = prepare_alone(&mut pan, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 3);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct AutoPan<F> {
    wave: LfoWave,
    rate: Rate,
    depth: Param<Bipolar>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> AutoPan<F> {
    /// An auto-pan moving the position with `wave` at `rate` and `depth`, and the cells that move
    /// them.
    #[must_use]
    pub fn new(wave: LfoWave, rate: Hz, depth: Bipolar) -> (Self, AutoPanControls) {
        let controls = AutoPanControls {
            rate: Param::new(rate),
            depth: Param::new(depth),
        };
        let node = Self {
            wave,
            rate: Rate::Hertz(controls.rate.clone()),
            depth: controls.depth.clone(),
            float: PhantomData,
        };
        (node, controls)
    }

    /// An auto-pan whose wave is locked to the song position of `transport`, a cycle every
    /// `division` beats, at `depth`, and the cells that move them.
    ///
    /// ```
    /// use tutti_graph_node::testing::prepare_alone;
    /// use tutti_graph_node::RenderConfig;
    /// use tutti_nodes_modulator::tutti_timeline::Transport;
    /// use tutti_nodes_modulator::{AutoPan, LfoWave, Publisher};
    /// use tutti_tempo::TempoMap;
    /// use tutti_units::{BeatDuration, Bipolar, Bpm, SampleRate, Samples};
    ///
    /// let transport = Publisher::new(Transport::new(
    ///     TempoMap::constant(Bpm::new(120.0).unwrap()),
    ///     Default::default(),
    ///     SampleRate::HZ_48000,
    ///     Samples::new(512),
    /// ));
    /// let (mut pan, controls) =
    ///     AutoPan::<f32>::synced(LfoWave::Sine, &transport, BeatDuration::new(4.0), Bipolar::MAX);
    /// controls.division.store(BeatDuration::new(2.0));
    /// let (declaration, _processor) = prepare_alone(&mut pan, &RenderConfig::default())?;
    /// assert_eq!(declaration.audio_inputs().len(), 2);
    /// # Ok::<(), tutti_graph_node::PrepareError>(())
    /// ```
    #[must_use]
    pub fn synced(
        wave: LfoWave,
        transport: &Publisher<Transport>,
        division: BeatDuration,
        depth: Bipolar,
    ) -> (Self, SyncedAutoPanControls) {
        let controls = SyncedAutoPanControls {
            division: Param::new(division),
            transport_losses: SharedCounter::new(),
            depth: Param::new(depth),
        };
        let node = Self {
            wave,
            rate: Rate::Beats(
                transport.clone(),
                controls.division.clone(),
                controls.transport_losses.clone(),
            ),
            depth: controls.depth.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The dsp controls for a rate and a depth, in that order.
fn aim(values: [f64; 2]) -> dsp::AutoPanControls {
    dsp::AutoPanControls {
        rate: Hz::new(values[0]),
        depth: Bipolar::clamped(values[1]),
    }
}

impl<F: Float> Node<F> for AutoPan<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let config = cx.config();
        let top = nyquist(config.sample_rate());
        let mut ports = Ports::new();
        let signal = ports.audio_input(ChannelMap::STEREO);
        let rate = match &self.rate {
            Rate::Hertz(cell) => Source::Cell(Control::declare(
                &mut ports,
                cell.clone(),
                Offset::Octaves,
                -top..=top,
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
            Bipolar::MIN..=Bipolar::MAX,
        );
        let out = ports.audio_output(ChannelMap::STEREO);
        let designed = [rate.value(), depth.value()];
        let pan = dsp::AutoPan::new(
            config.sample_rate(),
            self.wave,
            &aim(designed),
            Samples::new(GRID),
        );
        ports.set_latency(pan.latency());
        let processor = AutoPanProcessor {
            pan,
            designed: DesignedValues::new(designed),
            depth_now: designed[1],
            idle: Idle::new(Tail::None),
            signal,
            rate,
            depth,
            out,
        };
        Ok(ports.finish(processor))
    }
}

/// What the processor's rate comes from.
enum Source {
    Cell(Control<Hz>),
    Song(Song),
}

impl Source {
    /// The rate with nothing on its input: a synced node's is the song's, which each frame gives.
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

struct AutoPanProcessor {
    pan: dsp::AutoPan,
    designed: DesignedValues<2>,
    /// The depth as last read on the grid.
    depth_now: f64,
    idle: Idle,
    signal: AudioInput,
    rate: Source,
    depth: Control<Bipolar>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for AutoPanProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once: the frames before it run on them.
        let adding = self.idle.is_first_call() && first.get() > 0;
        if adding {
            let values = [self.rate.value(), self.depth.value()];
            self.depth_now = values[1];
            if self.designed.update(values) {
                self.pan.retarget(&aim(values));
            }
            self.pan.jump_to_target();
        }
        // The wave and the depth ramp run through the skipped frames before any cell is read, so a
        // woken node runs them on the values it had.
        let starting = self.idle.is_first_call();
        let skipped = self.idle.start_block(first, frames);
        self.pan.advance(skipped);
        let mut even = true;
        if let Source::Song(song) = &mut self.rate {
            song.advance(skipped);
            even = song.runs_evenly(first, frames);
            if starting {
                // A wave that starts is where the song is, with no glide to it.
                self.pan.locate(song.cycles_at(first));
                self.pan.jump_to_target();
            }
        }
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.rate.is_silent(&inputs)
                && self.depth.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                match &mut self.rate {
                    Source::Cell(rate) => {
                        if cell.on_grid {
                            let values = [rate.value(), self.depth.value()];
                            if self.designed.update(values) {
                                self.pan.retarget(&aim(values));
                            }
                        }
                        let signals = dsp::AutoPanSignals {
                            rate: rate.modulation(&inputs, cell.range.clone()),
                            depth: self.depth.modulation(&inputs, cell.range.clone()),
                        };
                        run_range(&input, &mut output, cell.range, |block| {
                            self.pan.process(signals, block)
                        });
                    }
                    Source::Song(song) => {
                        if cell.on_grid {
                            self.depth_now = self.depth.value();
                        }
                        song.play(first, &cell, |frame, place| {
                            let values = [place.speed.get(), self.depth_now];
                            if self.designed.update(values) {
                                self.pan.retarget(&aim(values));
                            }
                            // The wave is where the song is at every frame, and glides to a place the
                            // song jumps to.
                            if place.jumped {
                                self.pan.locate(place.cycles);
                            } else {
                                self.pan.follow(place.cycles);
                            }
                            let signals = dsp::AutoPanSignals {
                                rate: Modulation {
                                    law: Offset::Octaves,
                                    frames: &[F::ZERO],
                                },
                                depth: self.depth.modulation(&inputs, frame.clone()),
                            };
                            run_range(&input, &mut output, frame, |block| {
                                self.pan.process(signals, block)
                            });
                        });
                    }
                }
            }
        }
        if self.idle.rest(quiet && even, frames, || {}) {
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
