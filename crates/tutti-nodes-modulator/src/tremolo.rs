//! The tremolo node.

use crate::{GRID, nyquist};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_dsp_modulator as dsp;
use tutti_dsp_oscillator::LfoWave;
use tutti_graph_controls::{Control, DesignedValues, Grid, LinearLaw, OctaveLaw, Ports, run_range};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_graph_transport::tempo_sync::{Rate, Song};
use tutti_graph_transport::{TransportReadings, TransportSource};
use tutti_param::{Controls, Param};
use tutti_units::{BeatDuration, Bipolar, Frame, Hz, Samples, Tail};

/// The knobs of a [`Tremolo`]: how fast and how deep the volume pulses.
///
/// Clones are the same knobs, so any thread can have one. The node limits them when it reads them:
/// the rate to plus or minus half the sample rate, and the depth to -1 to 1.
#[derive(Clone, Debug, Controls)]
pub struct TremoloControls {
    /// Pulses a second. A negative rate runs the wave backwards.
    ///
    /// A control input moves it in octaves: +1 doubles it.
    pub rate: Param<Hz>,
    /// How far the gain falls: 0 not at all, 1 down to silence.
    ///
    /// A negative depth turns the wave upside down. A control input adds to it.
    pub depth: Param<Bipolar>,
}

/// The knobs of a [`Tremolo`] made with [`synced`](Tremolo::synced).
///
/// Clones are the same knobs, so any thread can have one.
#[derive(Clone, Debug, Controls)]
pub struct SyncedTremoloControls {
    /// The beats in one cycle: 1 is a quarter note.
    ///
    /// A length that is not above zero and finite keeps the wave at its start.
    pub division: Param<BeatDuration>,
    /// As [`TremoloControls::depth`].
    pub depth: Param<Bipolar>,
    /// What the node counts, to read from your program.
    #[controls(skip)]
    pub readings: TransportReadings,
}

/// Makes the volume of a signal pulse, with a slow wave.
///
/// Every channel gets the same gain. The wave is an *LFO* (low-frequency oscillator) of the
/// [`LfoWave`] you choose. [`new`](Self::new) runs it at a rate in hertz;
/// [`synced`](Self::synced) ties it to the beats of a song.
///
/// # Choosing the settings
///
/// At a depth of 0 the signal passes unchanged. At 1 it falls to silence at the trough of the wave.
/// In between, it falls to `1 - depth`. The sine and triangle start halfway, at a gain of
/// `1 - |depth| / 2` on frame 0.
///
/// The exact gain, for a wave value `u` between -1 and 1 and a depth `d`, is `1 - d (1 - u) / 2`
/// for a positive depth and `1 - |d| (1 + u) / 2` for a negative one.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the rate control input, mono: octaves to add (not on a synced node) |
/// | audio input 2 | the depth control input, mono: what to add to the depth |
/// | audio output 0 | the result, with the signal's channels |
///
/// A synced node has no rate input, so its depth input is audio input 1.
///
/// # Latency, tail and idle
///
/// There is no latency and no tail. The node rests while the signal and the control inputs are
/// silent (a synced one only while the song is stopped, or plays at one tempo with no
/// meter change and no loop). The wave keeps its
/// place while it rests, and writing a knob wakes it.
///
/// # Changing the settings
///
/// Knobs are read every [`GRID`] frames (16). The wave goes on from where it is when
/// the rate moves, and a new depth is reached in a straight line over 16 frames. See
/// [Changing a setting](crate#changing-a-setting).
///
/// # Following a song
///
/// A synced node reads a *transport*: whether the song plays, and at which beat and tempo. A cycle
/// starts on every multiple of `division` beats. A change of tempo keeps it in time. A seek or a
/// loop wrap moves the wave to the new place, and a stopped song holds it still.
///
/// The transport must count frames at the graph's sample rate. Adding the node fails with
/// [`TransportRateError`](crate::TransportRateError) otherwise. One published later at another rate
/// is counted in [`transport_losses`](TransportReadings::transport_losses) and ignored: the wave
/// runs on at its last speed until a transport at the right rate arrives.
///
/// A change queued on the transport
/// ([`Transport::next_change`](tutti_timeline::Transport::next_change)) takes effect on its frame.
/// If it arrives after the node has passed that frame, it takes effect from the next frame and is
/// counted as lost. So give [`Machine::command`](tutti_timeline::Machine::command) a frame that no
/// node has rendered yet: the frames rendered plus the graph's output latency.
///
/// # Examples
///
/// A 100 Hz square wave on a steady signal, run alone for one cycle of 480 samples:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_modulator::{LfoWave, Tremolo};
/// use tutti_units::{Bipolar, Hz};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let half = Bipolar::new(0.5).unwrap();
/// let (mut tremolo, _controls) =
///     Tremolo::<f32>::new(ChannelMap::MONO, LfoWave::Square, Hz::new(100.0), half);
///
/// let mut rig = NodeRig::prepare(&mut tremolo, RenderConfig::default())?;
/// let [signal, _rate, _depth] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0).fill(1.0);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(480), start)?;
///
/// let heard = rig.audio_output(out);
/// assert!((heard.plane(0)[120] - 1.0).abs() < 1e-6); // the wave is up: full
/// assert!((heard.plane(0)[360] - 0.5).abs() < 1e-6); // down: 1 - depth
/// # Ok::<(), Box<dyn std::error::Error>>(())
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
    /// Creates a tremolo for the channels of `map`, and the knobs that move it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_modulator::{LfoWave, Tremolo};
    /// use tutti_units::{Bipolar, Hz};
    ///
    /// let (_node, controls) =
    ///     Tremolo::<f32>::new(ChannelMap::STEREO, LfoWave::Sine, Hz::new(5.0), Bipolar::MAX);
    /// controls.depth.store(Bipolar::new(0.25).unwrap()); // gentler
    /// assert_eq!(controls.rate.load(), Hz::new(5.0));
    /// ```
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

    /// Creates a tremolo in time with a song, one cycle every `division` beats, and its knobs.
    ///
    /// # Examples
    ///
    /// Three quarters of a beat in, the sine is at its trough and a full depth gives silence:
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_modulator::tutti_timeline::{Playback, Transport};
    /// use tutti_nodes_modulator::{LfoWave, TransportPublisher, Tremolo};
    /// use tutti_tempo::TempoMap;
    /// use tutti_units::{Beat, BeatDuration, Bipolar, Bpm, SampleRate};
    /// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
    /// # use tutti_units::{Frame, Samples};
    ///
    /// // 120 beats a minute, playing from beat 0 at frame 0: a beat is 24 000 frames.
    /// let song = Transport::new(
    ///     TempoMap::constant(Bpm::new(120.0).unwrap()),
    ///     Default::default(),
    ///     SampleRate::HZ_48000,
    ///     Samples::new(512),
    /// )
    /// .with_playback(Playback::Playing { since: Frame::ZERO, from: Beat::ZERO })?;
    /// let transport = TransportPublisher::new(song);
    /// let (mut tremolo, _controls) = Tremolo::<f32>::synced(
    ///     ChannelMap::MONO,
    ///     LfoWave::Sine,
    ///     &transport,
    ///     BeatDuration::new(1.0),
    ///     Bipolar::MAX,
    /// );
    ///
    /// let mut rig = NodeRig::prepare(&mut tremolo, RenderConfig::default())?;
    /// let [signal, _depth] = rig.declaration().audio_inputs().indices()?;
    /// let [out] = rig.declaration().audio_outputs().indices()?;
    /// rig.audio_input_mut(signal).plane_mut(0).fill(1.0);
    /// # let trough = OutputFrame::new(Frame::new(18_000), Alignment::ZERO, Arrival::ZERO);
    /// rig.run(Samples::new(64), trough)?; // the block that starts at frame 18 000
    /// assert!(rig.audio_output(out).plane(0)[0].abs() < 1e-4);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn synced(
        map: ChannelMap,
        wave: LfoWave,
        transport: impl Into<TransportSource>,
        division: BeatDuration,
        depth: Bipolar,
    ) -> (Self, SyncedTremoloControls) {
        let (transport_losses, readings) = TransportReadings::new();
        let controls = SyncedTremoloControls {
            division: Param::new(division),
            readings,
            depth: Param::new(depth),
        };
        let node = Self {
            map,
            wave,
            rate: Rate::Beats(
                transport.into(),
                controls.division.clone(),
                transport_losses,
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
                OctaveLaw,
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
            LinearLaw,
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
        let latency = tremolo.latency();
        ports.set_latency(latency);
        let processor = TremoloProcessor {
            tremolo,
            designed: DesignedValues::new(designed),
            depth_now: designed[1],
            idle: Idle::new(latency, Tail::None),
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
