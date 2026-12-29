//! The LFO node, free-running or locked to a transport.

use crate::GRID;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_oscillator::{self as dsp, LfoWave};
use tutti_graph_controls::{Control, DesignedValues, Grid, Ports};
use tutti_graph_node::{
    AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_graph_transport::{
    SyncedTransport, TransportReadings, TransportSource, transport_grid_cycles,
};
use tutti_param::{Controls, Param};
use tutti_rt_metrics::SharedCounterWriter;
use tutti_timeline::Playback;
use tutti_units::{BeatDuration, Frame, Hz, Losses, SampleRate, Samples};

/// The knob of a free-running [`Lfo`]: its rate.
///
/// Clones are the same knob, so any thread can have one.
#[derive(Clone, Debug, Controls)]
pub struct LfoControls {
    /// The cycles a second. A negative rate runs the wave backwards.
    ///
    /// A control input moves it in octaves: +1 doubles it. The node limits it to plus or minus half
    /// the sample rate, and the wave moves by just under half a cycle a frame at most.
    pub rate: Param<Hz>,
}

/// The knob of an [`Lfo`] made with [`synced`](Lfo::synced): the length of a cycle in beats.
///
/// Clones are the same knob, so any thread can have one.
#[derive(Clone, Debug, Controls)]
pub struct SyncedLfoControls {
    /// The beats in one cycle: 1 is a quarter note.
    ///
    /// A length that is not above zero and finite keeps the wave at its start.
    pub division: Param<BeatDuration>,
    /// What the node counts, to read from your program.
    #[controls(skip)]
    pub readings: TransportReadings,
}

/// A slow repeating wave, from -1 to 1, to move a control with.
///
/// *LFO* stands for low-frequency oscillator. Use one for vibrato, a filter sweep or a volume that
/// pulses. [`new`](Self::new) runs it at a rate in hertz; [`synced`](Self::synced) ties it to the
/// beats of a song. For an envelope that follows notes, use [`Envelope`](crate::Envelope).
///
/// # Choosing the settings
///
/// The [`LfoWave`] is fixed when the node is built. The sine and triangle start at 0 and rise. The
/// square and the saws start just after a jump, and their jumps are smoothed so that they do not
/// click.
///
/// To set how far a control moves, put a gain node after the LFO. The
/// [crate page](crate#examples) does.
///
/// # Ports
///
/// A free-running LFO:
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the rate control input, mono: octaves to add to the rate |
/// | audio output 0 | the wave, mono |
///
/// A synced LFO has the output only. A rate input would take it out of time with the song.
///
/// # Latency, tail and idle
///
/// There is no latency. At a rate of 0, with nothing on the rate input, the node rests and keeps
/// putting out the value the wave stands at. Writing a rate wakes it. A synced LFO rests while the
/// song is stopped, and a new transport or a new length wakes it.
///
/// # Changing the rate
///
/// The rate is read every [`GRID`] frames (16). The wave goes on from where it is, so
/// it does not jump. A free wave counts the frames of the graph: it is at its start at frame 0,
/// even if the node is added later, and the frames before that are counted at the rate it then has.
///
/// # Following a song
///
/// A synced LFO reads a *transport*: whether the song plays, and at which beat and tempo. A cycle
/// starts on every multiple of [`division`](SyncedLfoControls::division) beats, and the wave is
/// read at the frame each sample is heard ([`Io::output_frame`]).
///
/// A change of tempo keeps it in time. A seek or a loop wrap moves the wave to the new position,
/// and a stopped song holds it still. The random waves take the value of the cycle's place in the
/// song.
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
/// A 100 Hz sine, run alone for one cycle of 480 samples:
///
/// ```
/// use tutti_nodes_modulation::{Lfo, LfoWave};
/// use tutti_units::Hz;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut lfo, _rate) = Lfo::<f32>::new(LfoWave::Sine, Hz::new(100.0));
///
/// let mut rig = NodeRig::prepare(&mut lfo, RenderConfig::default())?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(480), start)?;
///
/// let wave = rig.audio_output(out);
/// assert!((wave.plane(0)[120] - 1.0).abs() < 1e-4); // a quarter of a cycle: the crest
/// assert!((wave.plane(0)[360] + 1.0).abs() < 1e-4); // three quarters: the trough
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Lfo<F> {
    wave: LfoWave,
    rate: Rate,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Lfo<F> {
    /// Creates a free-running LFO of `wave` at `rate`, and the knob that moves the rate.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_modulation::{Lfo, LfoWave};
    /// use tutti_units::Hz;
    ///
    /// let (_node, controls) = Lfo::<f32>::new(LfoWave::Triangle, Hz::new(0.5));
    /// controls.rate.store(Hz::new(2.0)); // now twice a second
    /// assert_eq!(controls.rate.load(), Hz::new(2.0));
    /// ```
    #[must_use]
    pub fn new(wave: LfoWave, rate: Hz) -> (Self, LfoControls) {
        let controls = LfoControls {
            rate: Param::new(rate),
        };
        let node = Self {
            wave,
            rate: Rate::Hertz(controls.rate.clone()),
            float: PhantomData,
        };
        (node, controls)
    }

    /// Creates an LFO in time with a song, one cycle every `division` beats, and its knob.
    ///
    /// `transport` is a reference to a [`TransportPublisher`](crate::TransportPublisher), or
    /// another [`TransportSource`]. See
    /// [Following a song](Self#following-a-song).
    ///
    /// # Examples
    ///
    /// At 120 beats a minute a beat is 24 000 frames, so a quarter of a beat in, the sine is at its
    /// crest:
    ///
    /// ```
    /// use tutti_nodes_modulation::tutti_timeline::{Playback, Transport};
    /// use tutti_nodes_modulation::{Lfo, LfoWave, TransportPublisher};
    /// use tutti_tempo::TempoMap;
    /// use tutti_units::{Beat, BeatDuration, Bpm, SampleRate};
    /// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
    /// # use tutti_units::{Frame, Samples};
    ///
    /// // A song that plays from beat 0, starting at frame 0.
    /// let song = Transport::new(
    ///     TempoMap::constant(Bpm::new(120.0).unwrap()),
    ///     Default::default(),
    ///     SampleRate::HZ_48000,
    ///     Samples::new(512),
    /// )
    /// .with_playback(Playback::Playing { since: Frame::ZERO, from: Beat::ZERO })?;
    /// let transport = TransportPublisher::new(song);
    /// let one_beat = BeatDuration::new(1.0);
    /// let (mut lfo, _controls) = Lfo::<f32>::synced(LfoWave::Sine, &transport, one_beat);
    ///
    /// let mut rig = NodeRig::prepare(&mut lfo, RenderConfig::default())?;
    /// let [out] = rig.declaration().audio_outputs().indices()?;
    /// # let quarter = OutputFrame::new(Frame::new(6_000), Alignment::ZERO, Arrival::ZERO);
    /// rig.run(Samples::new(64), quarter)?; // the block that starts at frame 6 000
    /// assert!((rig.audio_output(out).plane(0)[0] - 1.0).abs() < 1e-4);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn synced(
        wave: LfoWave,
        transport: impl Into<TransportSource>,
        division: BeatDuration,
    ) -> (Self, SyncedLfoControls) {
        let (transport_losses, readings) = TransportReadings::new();
        let controls = SyncedLfoControls {
            division: Param::new(division),
            readings,
        };
        let node = Self {
            wave,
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

/// What the rate of a node is given by.
#[derive(Debug)]
enum Rate {
    Hertz(Param<Hz>),
    Beats(
        TransportSource,
        Param<BeatDuration>,
        SharedCounterWriter<Losses>,
    ),
}

impl<F: Float> Node<F> for Lfo<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let sample_rate = cx.config().sample_rate();
        let top = Hz::new(sample_rate.get() / 2.0);
        let mut ports = Ports::new();
        let cell = match &self.rate {
            Rate::Hertz(cell) => cell,
            Rate::Beats(transport, division, transport_losses) => {
                let out = ports.audio_output(ChannelMap::MONO);
                let processor = SyncedLfoProcessor {
                    lfo: dsp::Lfo::new(self.wave, Hz::ZERO, sample_rate),
                    sample_rate,
                    transport: SyncedTransport::new(transport, transport_losses.clone(), cx)
                        .map_err(PrepareError::failed)?,
                    division: division.clone(),
                    length: None,
                    stands: true,
                    out,
                };
                return Ok(ports.finish(processor));
            }
        };
        let rate = Control::declare(&mut ports, cell.clone(), Offset::Octaves, -top..=top);
        let out = ports.audio_output(ChannelMap::MONO);
        let designed = rate.value();
        let processor = LfoProcessor {
            lfo: dsp::Lfo::new(self.wave, Hz::new(designed), sample_rate),
            sample_rate,
            designed: DesignedValues::new([designed]),
            started: false,
            rate,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct LfoProcessor {
    lfo: dsp::Lfo,
    sample_rate: SampleRate,
    designed: DesignedValues<1>,
    started: bool,
    rate: Control<Hz>,
    out: AudioOutput,
}

impl LfoProcessor {
    fn aim(&mut self, rate: f64) {
        if self.designed.update([rate]) {
            self.lfo.retarget(Hz::new(rate), self.sample_rate);
        }
    }
}

impl<F: Float> Processor<F> for LfoProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        if !self.started {
            self.started = true;
            self.aim(self.rate.value());
            // The frames before the first call have run at the rate of that call.
            self.lfo.advance(Samples::new(
                usize::try_from(first.get()).unwrap_or(usize::MAX),
            ));
        }
        let (inputs, mut outputs) = io.audio();
        let mut output = outputs.get_mut(self.out);
        for cell in Grid::new(GRID).cells(first, frames) {
            if cell.on_grid {
                let rate = self.rate.value_at(&inputs, cell.range.start);
                self.aim(rate);
            }
            for y in &mut output.plane_mut(0)[cell.range] {
                *y = F::from_design(self.lfo.value().get());
                self.lfo.advance(Samples::new(1));
            }
        }
        // At a rate of 0 the phase stands, and the wave with it until a rate is written.
        let stands = self.rate.is_silent(&inputs)
            && self.rate.value() == 0.0
            && self.designed == DesignedValues::new([0.0]);
        if stands {
            io.rest_audio(self.out, 0, F::from_design(self.lfo.value().get()));
            io.report_idle();
        }
    }
}

struct SyncedLfoProcessor {
    lfo: dsp::Lfo,
    sample_rate: SampleRate,
    transport: SyncedTransport,
    division: Param<BeatDuration>,
    /// The beats of a cycle as last read on the grid.
    length: Option<BeatDuration>,
    /// Whether the wave does not move: the last transport followed was stopped, or none was.
    stands: bool,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for SyncedLfoProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        let Self {
            lfo,
            sample_rate,
            transport,
            division,
            length,
            stands,
            out,
        } = self;
        let (_, mut outputs) = io.audio();
        let mut output = outputs.get_mut(*out);
        transport.read(first..first + frames, |transport| {
            let Some(transport) = transport else {
                // The wave runs on at the last rate it was given, from the place it was last put
                // at, which is that of the frame before.
                for y in &mut output.plane_mut(0)[..frames.get()] {
                    lfo.advance(Samples::new(1));
                    *y = F::from_design(lfo.value().get());
                }
                return;
            };
            for cell in Grid::new(GRID).cells(first, frames) {
                let beats = match *length {
                    Some(beats) if !cell.on_grid => beats,
                    _ => *length.insert(division.load()),
                };
                let start = cell.range.start as u64;
                for (frame, y) in (first.get() + start..).zip(&mut output.plane_mut(0)[cell.range])
                {
                    // The phase is the position's at every frame; the rate is the width of the
                    // band-limited jumps.
                    let frame = Frame::new(frame);
                    let (cycles, rate) = transport_grid_cycles(transport.at(frame), beats, frame);
                    lfo.retarget(rate, *sample_rate);
                    lfo.locate(cycles);
                    *y = F::from_design(lfo.value().get());
                }
            }
            let last = transport.at(first + Samples::new(frames.get() - 1));
            *stands = matches!(last.playback(), Playback::Stopped { .. });
        });
        // A stopped transport's place stands, and the wave with it until the transport or the
        // length is written.
        if *stands {
            io.rest_audio(*out, 0, F::from_design(lfo.value().get()));
            io.report_idle();
        }
    }

    fn wakes(&mut self, first: Frame, frames: Samples) -> bool {
        let division = self.division.load();
        self.transport.wakes(first, frames)
            || self
                .length
                .is_some_and(|read| read.get().to_bits() != division.get().to_bits())
    }
}
