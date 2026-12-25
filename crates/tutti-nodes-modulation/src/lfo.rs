//! The LFO node, free-running or locked to a transport.

use crate::GRID;
use arc_lend::Publisher;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_oscillator::{self as dsp, LfoWave};
use tutti_graph_node::{
    AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{
    Control, DesignedValues, Grid, Ports, SyncedTransport, transport_grid_cycles,
};
use tutti_param::Param;
use tutti_rt_metrics::SharedCounter;
use tutti_timeline::{Playback, Transport};
use tutti_units::{BeatDuration, Frame, Hz, Losses, SampleRate, Samples};

/// The cell an app writes to move an [`Lfo`]; clones share it.
#[derive(Clone, Debug)]
pub struct LfoControls {
    /// How many cycles a second the wave goes through; a negative rate runs it backwards. A control
    /// input moves it in octaves: +1 doubles it. The node reads it clamped to plus or minus half
    /// the sample rate, and the wave advances by just under half a cycle a frame at most.
    pub rate: Param<Hz>,
}

/// The cell an app writes to move an [`Lfo`] made [`synced`](Lfo::synced); clones share it.
#[derive(Clone, Debug)]
pub struct SyncedLfoControls {
    /// The beats of one cycle: 1 is a quarter note. A length that is not above zero and finite
    /// holds the wave at the start of its first cycle.
    pub division: Param<BeatDuration>,
    /// The publications of a transport at another rate than the graph's, which the node did not
    /// follow (`refused`): [`SyncedTransport`].
    pub other_rate: SharedCounter<Losses>,
}

/// A low-frequency oscillator over `tutti_dsp_oscillator::Lfo`: a control signal in `-1..=1`, of a
/// wave chosen when it is built, free-running ([`new`](Self::new)) or locked to the song position of
/// a published transport ([`synced`](Self::synced)).
///
/// The sine and the triangle start at 0 and rise, the square and the saws start at the end of a
/// jump, and the jumps are band-limited as the dsp does it. A free wave counts the graph's frames:
/// its phase is 0 at frame 0 of the graph's outputs, wherever the node was added. A depth is a gain
/// on the output, which is the graph's to add.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the rate control input, mono, an offset in octaves;
/// 2. audio output 0: the wave, mono.
///
/// There is no signal input and the node has no latency. A synced node has no rate control input,
/// which would take its phase off the song: its one port is the wave.
///
/// # Tempo sync
///
/// A node made [`synced`](Self::synced) reads the transport at the frame each sample comes out at
/// ([`Io::output_frame`]) and plays the wave at the phase of the song position: a cycle of
/// [`division`](SyncedLfoControls::division) beats starts on each line of the transport's grid of
/// that length (`Transport::next_grid_frame`), at its phase 0. A change of tempo keeps the lock, a
/// seek or a loop wrap puts the phase where the new position has it, and a stopped transport holds
/// the wave at the phase of its position. A random wave takes the value of the cycle's place in the
/// song. The length is taken at the points of the control grid.
///
/// # Controls
///
/// The rate is taken at every frame that is a multiple of [`GRID`], counted from frame 0 of the
/// graph's outputs, at the value the control has at that frame; the wave keeps its phase when the
/// rate moves. A node first called past frame 0 takes its rate at once and runs the frames before
/// it at that rate.
///
/// # Idle
///
/// The renderer calls the node in every block while its wave moves. At a rate of 0, with the rate
/// control input silent, it reports idle and names the value the wave stands at
/// ([`Io::rest_audio`](tutti_graph_node::Io::rest_audio)), and a write of the rate wakes it. A
/// synced LFO does so while its transport is stopped, and a publication or a write of its length
/// wakes it.
///
/// # The transport's rate
///
/// `prepare` refuses a transport that counts frames at another rate than the graph's
/// ([`TransportRateError`](crate::TransportRateError)), and one published later is counted in
/// [`other_rate`](SyncedLfoControls::other_rate) and not followed. While it is, the wave runs on at the speed it had,
/// as it would if the tempo stayed, and it is put back on the song when a transport at the graph's rate is published:
/// the tone goes on with no step or stop.
///
/// A transport change is exact only when it takes effect at least the graph's output latency after the next block; one
/// that takes effect sooner is heard from the node's next output frame, and a beat before that frame (the downbeat of a
/// Play included) is not given.
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_modulation::{Lfo, LfoWave};
/// use tutti_units::Hz;
///
/// let (mut lfo, controls) = Lfo::<f32>::new(LfoWave::Sine, Hz::new(5.0));
/// controls.rate.store(Hz::new(2.0));
/// let (declaration, _processor) = prepare_alone(&mut lfo, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 1);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Lfo<F> {
    wave: LfoWave,
    rate: Rate,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Lfo<F> {
    /// An LFO of `wave` at `rate`, and the cell that moves the rate.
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

    /// An LFO of `wave` locked to the song position of `transport`, a cycle every `division` beats,
    /// and the cell that moves the length.
    ///
    /// ```
    /// use tutti_graph_node::testing::prepare_alone;
    /// use tutti_graph_node::RenderConfig;
    /// use tutti_nodes_modulation::tutti_timeline::Transport;
    /// use tutti_nodes_modulation::{Lfo, LfoWave, Publisher};
    /// use tutti_tempo::TempoMap;
    /// use tutti_units::{BeatDuration, Bpm, SampleRate, Samples};
    ///
    /// let transport = Publisher::new(Transport::new(
    ///     TempoMap::constant(Bpm::new(120.0).unwrap()),
    ///     Default::default(),
    ///     SampleRate::HZ_48000,
    ///     Samples::new(512),
    /// ));
    /// let (mut lfo, controls) =
    ///     Lfo::<f32>::synced(LfoWave::Sine, &transport, BeatDuration::new(1.0));
    /// controls.division.store(BeatDuration::new(0.5));
    /// let (declaration, _processor) = prepare_alone(&mut lfo, &RenderConfig::default())?;
    /// assert!(declaration.audio_inputs().is_empty());
    /// # Ok::<(), tutti_graph_node::PrepareError>(())
    /// ```
    #[must_use]
    pub fn synced(
        wave: LfoWave,
        transport: &Publisher<Transport>,
        division: BeatDuration,
    ) -> (Self, SyncedLfoControls) {
        let controls = SyncedLfoControls {
            division: Param::new(division),
            other_rate: SharedCounter::new(),
        };
        let node = Self {
            wave,
            rate: Rate::Beats(
                transport.clone(),
                controls.division.clone(),
                controls.other_rate.clone(),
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
        Publisher<Transport>,
        Param<BeatDuration>,
        SharedCounter<Losses>,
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
            Rate::Beats(transport, division, other_rate) => {
                let out = ports.audio_output(ChannelMap::MONO);
                let processor = SyncedLfoProcessor {
                    lfo: dsp::Lfo::new(self.wave, Hz::ZERO, sample_rate),
                    sample_rate,
                    transport: SyncedTransport::new(transport, other_rate.clone(), cx)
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
        transport.read(|transport| {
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
                    let (cycles, rate) = transport_grid_cycles(transport, beats, Frame::new(frame));
                    lfo.retarget(rate, *sample_rate);
                    lfo.locate(cycles);
                    *y = F::from_design(lfo.value().get());
                }
            }
            *stands = matches!(transport.playback(), Playback::Stopped { .. });
        });
        // A stopped transport's place stands, and the wave with it until the transport or the
        // length is written.
        if *stands {
            io.rest_audio(*out, 0, F::from_design(lfo.value().get()));
            io.report_idle();
        }
    }

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        let division = self.division.load();
        self.transport.written()
            || self
                .length
                .is_some_and(|read| read.get().to_bits() != division.get().to_bits())
    }
}
