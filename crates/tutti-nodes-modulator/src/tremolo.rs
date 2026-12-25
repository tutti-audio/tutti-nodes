//! The tremolo node.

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

/// The cells an app writes to move a [`Tremolo`]; clones share the cells.
///
/// The rate is clamped to plus or minus half the sample rate it is prepared for and the depth to
/// `-1..=1`, where the effect reads them, after the control input has moved them; a cell keeps what
/// was written.
#[derive(Clone, Debug)]
pub struct TremoloControls {
    /// How fast the gain swings; a negative rate runs the wave backwards. A control input moves it
    /// in octaves: +1 doubles it.
    pub rate: Param<Hz>,
    /// How far the gain falls below unity: 0 none, 1 down to silence at the trough of the wave, and
    /// a negative depth swings the other way. A control input adds to it.
    pub depth: Param<Bipolar>,
}

/// The cells an app writes to move an [`Tremolo`] made [`synced`](Tremolo::synced); clones share the
/// cells.
#[derive(Clone, Debug)]
pub struct SyncedTremoloControls {
    /// The beats of one cycle: 1 is a quarter note. A length that is not above zero and finite
    /// holds the wave at the start of its first cycle.
    pub division: Param<BeatDuration>,
    /// As [`TremoloControls::depth`].
    pub depth: Param<Bipolar>,
    /// The transport changes published after the node rendered their frame (`lost`), and the
    /// publications at another rate than the graph's, which the node did not follow
    /// (`refused`): [`SyncedTransport`](tutti_nodes_control::SyncedTransport).
    pub transport_losses: SharedCounter<Losses>,
}

/// A tremolo over tutti-dsp-modulator: every channel scaled by one gain that an LFO swings, of a
/// width and a wave chosen when it is built.
///
/// With the depth `d` and the wave `u` in `-1..=1` at a frame the gain is `1 - d (1 - u) / 2` for a
/// positive depth, so it swings between 1 at the crest of the wave and `1 - d` at its trough, and
/// `1 - |d| (1 + u) / 2` for a negative one, which swings the other way. A depth of 0 passes the
/// signal unchanged. The sine and the triangle start at 0, so frame 0 of the graph's outputs has the
/// gain `1 - |d| / 2`, and the wave counts the graph's frames wherever the node was added. The output
/// is the modulated signal alone.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the rate control input, mono, an offset in octaves;
/// 3. audio input 2: the depth control input, mono, an offset added to the depth;
/// 4. audio output 0: the modulated signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The effect is aimed at every frame that is a multiple of [`GRID`], counted from frame 0 of the
/// graph's outputs, at the value each control has at that frame, so the output is the same bits
/// whatever the renderer's block length. The wave keeps its phase when the rate moves, and the
/// depth reaches a new value in a line over [`GRID`] frames. The effect is aimed again only when a
/// value moved. A rate control input is therefore read at the grid and not at every frame.
///
/// # Latency, tail and idle
///
/// The latency is none and the tail is none: the gain applies to the frame it is computed for. The
/// node reports idle in the first call whose signal and control inputs are all silent, and the
/// renderer then skips it with exact zeros out. A write to a cell wakes a skipped node
/// (`Processor::wakes`), which moves the wave and the depth ramp on by the frames skipped
/// (`Tremolo::advance`), on the values it had, before it reads the cell: from that call on it plays
/// as a node called all along does, so a written rate applies from its own block and a written
/// depth ramps. A node first called past frame 0 of the graph's outputs takes its cells at once, and the frames
/// before it run on them.
///
/// # The transport's rate
///
/// `prepare` refuses a transport that counts frames at another rate than the graph's
/// ([`TransportRateError`](crate::TransportRateError)), and one published later is counted in
/// [`transport_losses`](SyncedTremoloControls::transport_losses) and not followed. While it is, the wave runs on at the speed it
/// had, as it would if the tempo stayed, and it is put back on the song when a transport at the graph's rate is
/// published: the tone goes on with no step or stop.
///
/// Each change queued on the transport ([`Transport::next_change`]) is followed on its frame. One published after the
/// node rendered that frame is followed from the next one, a beat between them not given, and is counted in
/// [`transport_losses`](SyncedTremoloControls::transport_losses) as lost. So an app gives [`Machine::command`](tutti_timeline::Machine::command) the
/// first frame no node has rendered: the frames rendered, and the graph's output latency after them.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_modulator::{LfoWave, Tremolo};
/// use tutti_units::{Bipolar, Hz};
///
/// let (mut tremolo, controls) = Tremolo::<f32>::new(
///     ChannelMap::STEREO,
///     LfoWave::Sine,
///     Hz::new(5.0),
///     Bipolar::new(0.5).unwrap(),
/// );
/// controls.depth.store(Bipolar::new(1.0).unwrap());
/// let (declaration, _processor) = prepare_alone(&mut tremolo, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 3);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Tremolo<F> {
    map: ChannelMap,
    wave: LfoWave,
    rate: Rate,
    depth: Param<Bipolar>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Tremolo<F> {
    /// A tremolo over `map` swinging the gain with `wave` at `rate` and `depth`, and the cells
    /// that move them.
    #[must_use]
    pub fn new(
        map: ChannelMap,
        wave: LfoWave,
        rate: Hz,
        depth: Bipolar,
    ) -> (Self, TremoloControls) {
        let controls = TremoloControls {
            rate: Param::new(rate),
            depth: Param::new(depth),
        };
        let node = Self {
            map,
            wave,
            rate: Rate::Hertz(controls.rate.clone()),
            depth: controls.depth.clone(),
            float: PhantomData,
        };
        (node, controls)
    }

    /// A tremolo over `map` whose wave is locked to the song position of `transport`, a cycle every
    /// `division` beats, at `depth`, and the cells that move them.
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_graph_node::testing::prepare_alone;
    /// use tutti_graph_node::RenderConfig;
    /// use tutti_nodes_modulator::tutti_timeline::Transport;
    /// use tutti_nodes_modulator::{LfoWave, Publisher, Tremolo};
    /// use tutti_tempo::TempoMap;
    /// use tutti_units::{BeatDuration, Bipolar, Bpm, SampleRate, Samples};
    ///
    /// let transport = Publisher::new(Transport::new(
    ///     TempoMap::constant(Bpm::new(120.0).unwrap()),
    ///     Default::default(),
    ///     SampleRate::HZ_48000,
    ///     Samples::new(512),
    /// ));
    /// let (mut tremolo, controls) = Tremolo::<f32>::synced(
    ///     ChannelMap::STEREO,
    ///     LfoWave::Sine,
    ///     &transport,
    ///     BeatDuration::new(1.0),
    ///     Bipolar::MAX,
    /// );
    /// controls.division.store(BeatDuration::new(0.5));
    /// let (declaration, _processor) = prepare_alone(&mut tremolo, &RenderConfig::default())?;
    /// assert_eq!(declaration.audio_inputs().len(), 2);
    /// # Ok::<(), tutti_graph_node::PrepareError>(())
    /// ```
    #[must_use]
    pub fn synced(
        map: ChannelMap,
        wave: LfoWave,
        transport: &Publisher<Transport>,
        division: BeatDuration,
        depth: Bipolar,
    ) -> (Self, SyncedTremoloControls) {
        let controls = SyncedTremoloControls {
            division: Param::new(division),
            transport_losses: SharedCounter::new(),
            depth: Param::new(depth),
        };
        let node = Self {
            map,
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
fn aim(values: [f64; 2]) -> dsp::TremoloControls {
    dsp::TremoloControls {
        rate: Hz::new(values[0]),
        depth: Bipolar::clamped(values[1]),
    }
}

impl<F: Float> Node<F> for Tremolo<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let config = cx.config();
        let top = nyquist(config.sample_rate());
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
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
        let out = ports.audio_output(self.map);
        let designed = [rate.value(), depth.value()];
        let tremolo = dsp::Tremolo::new(
            self.map.channels(),
            config.sample_rate(),
            self.wave,
            &aim(designed),
            Samples::new(GRID),
        );
        ports.set_latency(tremolo.latency());
        let processor = TremoloProcessor {
            tremolo,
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

struct TremoloProcessor {
    tremolo: dsp::Tremolo,
    designed: DesignedValues<2>,
    /// The depth as last read on the grid.
    depth_now: f64,
    idle: Idle,
    signal: AudioInput,
    rate: Source,
    depth: Control<Bipolar>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for TremoloProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once: the frames before it run on them.
        let adding = self.idle.is_first_call() && first.get() > 0;
        if adding {
            let values = [self.rate.value(), self.depth.value()];
            self.depth_now = values[1];
            if self.designed.update(values) {
                self.tremolo.retarget(&aim(values));
            }
            self.tremolo.jump_to_target();
        }
        // The wave and the depth ramp run through the skipped frames before any cell is read, so a
        // woken node runs them on the values it had.
        let starting = self.idle.is_first_call();
        let skipped = self.idle.start_block(first, frames);
        self.tremolo.advance(skipped);
        let mut even = true;
        if let Source::Song(song) = &mut self.rate {
            song.advance(skipped);
            even = song.runs_evenly(first, frames);
            if starting {
                // A wave that starts is where the song is, with no glide to it.
                self.tremolo.locate(song.cycles_at(first));
                self.tremolo.jump_to_target();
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
                                self.tremolo.retarget(&aim(values));
                            }
                        }
                        let signals = dsp::TremoloSignals {
                            rate: rate.modulation(&inputs, cell.range.clone()),
                            depth: self.depth.modulation(&inputs, cell.range.clone()),
                        };
                        run_range(&input, &mut output, cell.range, |block| {
                            self.tremolo.process(signals, block)
                        });
                    }
                    Source::Song(song) => {
                        if cell.on_grid {
                            self.depth_now = self.depth.value();
                        }
                        song.play(first, &cell, |frame, place| {
                            let values = [place.speed.get(), self.depth_now];
                            if self.designed.update(values) {
                                self.tremolo.retarget(&aim(values));
                            }
                            // The wave is where the song is at every frame, and glides to a place the
                            // song jumps to.
                            if place.jumped {
                                self.tremolo.locate(place.cycles);
                            } else {
                                self.tremolo.follow(place.cycles);
                            }
                            let signals = dsp::TremoloSignals {
                                rate: Modulation {
                                    law: Offset::Octaves,
                                    frames: &[F::ZERO],
                                },
                                depth: self.depth.modulation(&inputs, frame.clone()),
                            };
                            run_range(&input, &mut output, frame, |block| {
                                self.tremolo.process(signals, block)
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
