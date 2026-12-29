//! The automation node.

use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::BreakpointCurve;
use tutti_graph_controls::{Ports, PublishedValueReader, Setting};
use tutti_graph_node::{
    AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_graph_transport::{SyncedTransport, TransportReadings, TransportSource};
use tutti_param::Controls;
use tutti_rt_metrics::SharedCounterWriter;
use tutti_timeline::Playback;
use tutti_units::{Frame, Losses, Samples};

/// The handle of an [`Automation`]: sets a new curve while the song plays.
///
/// Clones are the same handle.
#[derive(Clone, Debug, Controls)]
pub struct AutomationControls {
    /// The curve played. One you set replaces it whole, from the next block.
    ///
    /// Setting it allocates and frees memory, so do not do that on the audio thread.
    #[controls(skip)]
    pub curve: Setting<BreakpointCurve>,
    /// What the node counts, to read from your program.
    #[controls(skip)]
    pub readings: TransportReadings,
}

/// Plays a curve drawn over the beats of a song, as a control signal.
///
/// This is what a DAW calls *automation*: a filter that opens over eight bars, a volume that dips
/// in the chorus. A [`BreakpointCurve`] holds the points, and the node reads it at the beat of the
/// song, frame by frame. To make a curve from a moving signal, use
/// [`AutomationRecorder`](crate::AutomationRecorder).
///
/// # What the values mean
///
/// The node puts out the curve's values as they are. A control input *adds* them to the control's
/// own value, in that control's unit: the number itself for a level, octaves for a frequency,
/// decibels for a gain.
///
/// So set the knob of the control you automate to the value the curve counts from: 0 for a level,
/// or 1 kHz for a cutoff whose curve counts octaves from 1 kHz.
///
/// A value too large for the sample type becomes its largest finite number.
///
/// # Following the song
///
/// The curve is read at the beat of the frame each sample is heard ([`Io::output_frame`]), so a
/// change of tempo, a loop wrap and a seek take effect on their frames. A stopped song gives the
/// value at the beat it stands on.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio output 0 | the curve's value, mono |
///
/// # Latency, tail and idle
///
/// There is no latency and no input. The node rests while the song is stopped, putting out the
/// value there. A new transport, a new curve or a queued change of the transport wakes it. While
/// the song plays it never rests.
///
/// # The transport's sample rate
///
/// The transport must count frames at the graph's sample rate. Adding the node fails with
/// [`TransportRateError`](crate::TransportRateError) otherwise. One published later at another rate
/// is counted in [`transport_losses`](TransportReadings::transport_losses) and ignored, and the
/// node holds its last value.
///
/// A change queued on the transport
/// ([`Transport::next_change`](tutti_timeline::Transport::next_change)) takes effect on its frame.
/// If it arrives after the node has passed that frame, it takes effect from the next frame and is
/// counted as lost. So give [`Machine::command`](tutti_timeline::Machine::command) a frame that no
/// node has rendered yet: the frames rendered plus the graph's output latency.
///
/// # Examples
///
/// A rise from 0 to 1 over four beats, heard two beats into the song:
///
/// ```
/// use tutti_nodes_modulation::tutti_timeline::{Playback, Transport};
/// use tutti_nodes_modulation::{Automation, Breakpoint, BreakpointCurve, Law, TransportPublisher};
/// use tutti_tempo::TempoMap;
/// use tutti_units::{Beat, Bpm, SampleRate};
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
///
/// let point = |at, value| Breakpoint { at: Beat::new(at), value, to_next: Law::Linear };
/// let rise = BreakpointCurve::try_from(vec![point(0.0, 0.0), point(4.0, 1.0)])?;
/// let (mut automation, _controls) = Automation::<f32>::new(&transport, rise);
///
/// let mut rig = NodeRig::prepare(&mut automation, RenderConfig::default())?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// // At 120 beats a minute, two beats are 48 000 frames.
/// # let two_beats = OutputFrame::new(Frame::new(48_000), Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), two_beats)?;
/// assert!((rig.audio_output(out).plane(0)[0] - 0.5).abs() < 1e-6);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Automation<F> {
    transport: TransportSource,
    curve: Setting<BreakpointCurve>,
    transport_losses: SharedCounterWriter<Losses>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Automation<F> {
    /// Creates a node that plays `curve` in time with `transport`, and its handle.
    ///
    /// # Examples
    ///
    /// A curve can be replaced while the node plays:
    ///
    /// ```
    /// use tutti_nodes_modulation::tutti_timeline::Transport;
    /// use tutti_nodes_modulation::{Automation, BreakpointCurve, TransportPublisher};
    /// use tutti_tempo::TempoMap;
    /// use tutti_units::{Bpm, SampleRate, Samples};
    ///
    /// let transport = TransportPublisher::new(Transport::new(
    ///     TempoMap::constant(Bpm::new(120.0).unwrap()),
    ///     Default::default(),
    ///     SampleRate::HZ_48000,
    ///     Samples::new(512),
    /// ));
    /// let (_node, controls) = Automation::<f32>::new(&transport, BreakpointCurve::default());
    /// controls.curve.set(BreakpointCurve::default());
    /// ```
    #[must_use]
    pub fn new(
        transport: impl Into<TransportSource>,
        curve: BreakpointCurve,
    ) -> (Self, AutomationControls) {
        let (transport_losses, readings) = TransportReadings::new();
        let controls = AutomationControls {
            curve: Setting::new(curve),
            readings,
        };
        let node = Self {
            transport: transport.into(),
            curve: controls.curve.clone(),
            transport_losses,
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for Automation<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let out = ports.audio_output(ChannelMap::MONO);
        let mut transport =
            SyncedTransport::new(&self.transport, self.transport_losses.clone(), cx)
                .map_err(PrepareError::failed)?;
        let mut curve = self.curve.reader(cx);
        let mut hint = 0;
        let last = transport.read(Frame::ZERO..Frame::ZERO, |transport| {
            transport.map_or(0.0, |transport| {
                let beat = transport.at(Frame::ZERO).position_at(Frame::ZERO).beat;
                curve.peek(|curve| curve.value_at(beat, &mut hint))
            })
        });
        let processor = AutomationProcessor {
            transport,
            curve,
            last,
            hint,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct AutomationProcessor {
    transport: SyncedTransport,
    curve: PublishedValueReader<BreakpointCurve>,
    /// The last value written.
    last: f64,
    /// Where the last read of the curve was. The curve checks it, so it holds through a seek, a
    /// loop wrap and another curve.
    hint: usize,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for AutomationProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        let Self {
            transport,
            curve,
            last,
            hint,
            out,
        } = self;
        // The value of a transport stopped at the end of the block, which every frame after it reads until the
        // transport changes or the curve is written.
        let mut stands = None;
        // Whether it stood at 0 for the whole block.
        let mut silent = true;
        {
            let (_, mut outputs) = io.audio();
            let mut output = outputs.get_mut(*out);
            let samples = &mut output.plane_mut(0)[..frames.get()];
            transport.read(first..first + frames, |transport| {
                let Some(transport) = transport else {
                    stands = Some(*last);
                    samples.fill(F::from_design(*last));
                    return;
                };
                curve.read(first, |curve| {
                    for (span, transport) in transport.spans(first..first + frames) {
                        let mut value_at = |frame: u64| {
                            let beat = transport.position_at(Frame::new(frame)).beat;
                            *last = curve.value_at(beat, hint);
                            *last
                        };
                        let (from, to) = (span.start.get(), span.end.get());
                        let start = first.get();
                        let samples = &mut samples[(from - start) as usize..(to - start) as usize];
                        stands = match transport.playback() {
                            Playback::Stopped { .. } => {
                                // A -0 becomes the +0 of a silent output.
                                let value = value_at(from) + 0.0;
                                samples.fill(F::from_design(value));
                                Some(value)
                            }
                            Playback::Playing { .. } => {
                                for (frame, y) in (from..).zip(samples) {
                                    *y = F::from_design(value_at(frame));
                                }
                                None
                            }
                        };
                        silent &= stands == Some(0.0);
                    }
                });
            });
        }
        match stands {
            Some(0.0) if silent => {
                // Also turns a -0 into the +0 a skipped node reads as.
                io.silence_audio_output(*out);
                io.report_idle();
            }
            Some(value) => {
                io.rest_audio(*out, 0, F::from_design(value));
                io.report_idle();
            }
            None => {}
        }
    }

    fn wakes(&mut self, first: Frame, frames: Samples) -> bool {
        self.transport.wakes(first, frames) || self.curve.has_new_value()
    }
}
