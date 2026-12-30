//! The auto-pan node.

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

/// The knobs of an [`AutoPan`]: how fast and how far the sound travels.
///
/// Clones are the same knobs, so any thread can have one. The node limits them when it reads them:
/// the rate to plus or minus half the sample rate, and the depth to -1 to 1.
#[derive(Clone, Debug, Controls)]
pub struct AutoPanControls {
    /// Trips from side to side and back a second. A negative rate runs the wave backwards.
    ///
    /// A control input moves it in octaves: +1 doubles it.
    pub rate: Param<Hz>,
    /// How far the sound travels either side of the centre: 0 not at all, 1 from hard left to
    /// right.
    ///
    /// A negative depth travels the opposite way. A control input adds to it.
    pub depth: Param<Bipolar>,
}

/// The knobs of an [`AutoPan`] made with [`synced`](AutoPan::synced).
///
/// Clones are the same knobs, so any thread can have one.
#[derive(Clone, Debug, Controls)]
pub struct SyncedAutoPanControls {
    /// The beats in one cycle: 1 is a quarter note.
    ///
    /// A length that is not above zero and finite keeps the wave at its start.
    pub division: Param<BeatDuration>,
    /// As [`AutoPanControls::depth`].
    pub depth: Param<Bipolar>,
    /// What the node counts, to read from your program.
    #[controls(skip)]
    pub readings: TransportReadings,
}

/// Moves a stereo sound between left and right with a slow wave.
///
/// It works on a stereo signal only. [`new`](Self::new) runs the wave at a rate in hertz;
/// [`synced`](Self::synced) ties it to the beats of a song. To hold a sound in one place instead,
/// use a panner from `tutti-nodes-spatial`.
///
/// # How loud each side is
///
/// A sound in both channels keeps the same total power wherever it is. At the centre each side is
/// -3 dB, about 0.71.
///
/// The position is `p = depth * u` for the wave `u` between -1 and 1. The left gain is
/// `cos(pi/4 (1 + p))` and the right one `sin(pi/4 (1 + p))`: the equal-power law of the MIDI
/// Default Pan Formula (RP-036). -1 is hard left and 1 is hard right. The sine and triangle start
/// at the centre on frame 0.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the stereo signal, left then right |
/// | audio input 1 | the rate control input, mono: octaves to add (not on a synced node) |
/// | audio input 2 | the depth control input, mono: what to add to the depth |
/// | audio output 0 | the panned signal, stereo |
///
/// A synced node has no rate input, so its depth input is audio input 1.
///
/// # Latency, tail and idle
///
/// There is no latency and no tail. It rests while the signal and control inputs are silent (a
/// synced one only while the song is stopped, or plays at one tempo with no meter change and no
/// loop), keeping its place in the wave.
///
/// # Changing the settings
///
/// As for [`Tremolo`](crate::Tremolo): knobs are read every [`GRID`] frames, a new
/// depth is reached over 16 frames, and control inputs are added at every frame.
///
/// # Following a song
///
/// A synced node follows a transport as [`Tremolo`](crate::Tremolo#following-a-song) does,
/// including what happens to a transport at another sample rate and to changes that arrive late.
///
/// # Examples
///
/// A 100 Hz square wave swings a sound hard right and then hard left:
///
/// ```
/// use tutti_nodes_modulator::{AutoPan, LfoWave};
/// use tutti_units::{Bipolar, Hz};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut pan, _controls) =
///     AutoPan::<f32>::new(LfoWave::Square, Hz::new(100.0), Bipolar::MAX);
///
/// let mut rig = NodeRig::prepare(&mut pan, RenderConfig::default())?;
/// let [signal, _rate, _depth] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// let mut input = rig.audio_input_mut(signal);
/// input.plane_mut(0).fill(1.0); // left
/// input.plane_mut(1).fill(1.0); // right
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(480), start)?;
///
/// let heard = rig.audio_output(out);
/// assert!(heard.plane(0)[120].abs() < 1e-6); // hard right: nothing on the left
/// assert!((heard.plane(1)[120] - 1.0).abs() < 1e-6);
/// assert!((heard.plane(0)[360] - 1.0).abs() < 1e-6); // hard left
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct AutoPan<F> {
    wave: LfoWave,
    rate: Rate,
    depth: Param<Bipolar>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> AutoPan<F> {
    /// Creates an auto-pan, and the knobs that move it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_modulator::{AutoPan, LfoWave};
    /// use tutti_units::{Bipolar, Hz};
    ///
    /// let (_node, controls) = AutoPan::<f32>::new(LfoWave::Sine, Hz::new(1.0), Bipolar::MAX);
    /// controls.rate.store(Hz::new(0.25)); // once every four seconds
    /// assert_eq!(controls.depth.load(), Bipolar::MAX);
    /// ```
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

    /// Creates an auto-pan in time with a song, one cycle every `division` beats, and its knobs.
    ///
    /// # Examples
    ///
    /// With a cycle of one beat, a quarter of a beat in the sound is hard right:
    ///
    /// ```
    /// use tutti_nodes_modulator::tutti_timeline::{Playback, Transport};
    /// use tutti_nodes_modulator::{AutoPan, LfoWave, TransportPublisher};
    /// use tutti_tempo::TempoMap;
    /// use tutti_units::{Beat, BeatDuration, Bipolar, Bpm, SampleRate};
    /// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
    /// # use tutti_units::{Frame, Samples};
    ///
    /// let song = Transport::new(
    ///     TempoMap::constant(Bpm::new(120.0).unwrap()),
    ///     Default::default(),
    ///     SampleRate::HZ_48000,
    ///     Samples::new(512),
    /// )
    /// .with_playback(Playback::Playing { since: Frame::ZERO, from: Beat::ZERO })?;
    /// let transport = TransportPublisher::new(song);
    /// let (mut pan, _controls) =
    ///     AutoPan::<f32>::synced(LfoWave::Sine, &transport, BeatDuration::new(1.0), Bipolar::MAX);
    ///
    /// let mut rig = NodeRig::prepare(&mut pan, RenderConfig::default())?;
    /// let [signal, _depth] = rig.declaration().audio_inputs().indices()?;
    /// let [out] = rig.declaration().audio_outputs().indices()?;
    /// rig.audio_input_mut(signal).plane_mut(0).fill(1.0);
    /// # let quarter = OutputFrame::new(Frame::new(6_000), Alignment::ZERO, Arrival::ZERO);
    /// rig.run(Samples::new(64), quarter)?; // the block that starts at frame 6 000
    /// assert!(rig.audio_output(out).plane(0)[0].abs() < 1e-4);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn synced(
        wave: LfoWave,
        transport: impl Into<TransportSource>,
        division: BeatDuration,
        depth: Bipolar,
    ) -> (Self, SyncedAutoPanControls) {
        let (transport_losses, readings) = TransportReadings::new();
        let controls = SyncedAutoPanControls {
            division: Param::new(division),
            readings,
            depth: Param::new(depth),
        };
        let node = Self {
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
        let out = ports.audio_output(ChannelMap::STEREO);
        let designed = [rate.value(), depth.value()];
        let pan = dsp::AutoPan::new(
            config.sample_rate(),
            self.wave,
            &aim(designed),
            Samples::new(GRID),
        );
        let latency = pan.latency();
        ports.set_latency(latency);
        let processor = AutoPanProcessor {
            pan,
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
