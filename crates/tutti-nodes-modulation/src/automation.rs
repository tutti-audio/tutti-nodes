//! The automation node.

use arc_lend::Publisher;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::BreakpointCurve;
use tutti_graph_node::{
    AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Ports, Published, SyncedTransport};
use tutti_rt_metrics::SharedCounter;
use tutti_timeline::{Playback, Transport};
use tutti_units::{Frame, Losses, Samples};

/// The cell an app publishes through to change what an [`Automation`] plays; clones share it.
#[derive(Clone, Debug)]
pub struct AutomationControls {
    /// The curve played. One published in place of it is swapped whole at the start of the next
    /// call. A publish allocates and frees: not for the audio thread.
    pub curve: Publisher<BreakpointCurve>,
    /// The transport changes published after the node rendered their frame (`lost`), and the
    /// publications at another rate than the graph's, which the node did not follow
    /// (`refused`): [`SyncedTransport`].
    pub transport_losses: SharedCounter<Losses>,
}

/// Plays a `tutti_dsp_interpolation::BreakpointCurve` against the song position of a published
/// transport: the automation of a control, as a mono control signal.
///
/// Every frame has the curve's value at the beat the transport reads at the frame the sample comes
/// out at ([`Io::output_frame`]), so it follows a change of tempo, a loop wrap and a seek on their
/// frames. A stopped transport gives the value at the beat it stands on.
///
/// # The values
///
/// The node writes the curve's values as they are: they are offsets for the control input they are
/// wired into, in that control's own kind (`tutti_dsp_interpolation::Offset`): added to the
/// control for a linear one, octaves for a frequency, decibels for a gain. The control's cell is
/// the base the curve moves, so an app that means the curve as the whole value stores the base
/// there (0 for a linear control, 1 kHz for a cutoff whose curve counts octaves from 1 kHz). A
/// value past the range of the graph's float is written as its largest finite number.
///
/// # Ports
///
/// The declaration is one audio output, mono: the signal. There is no input and no latency.
///
/// # Idle
///
/// The node reports idle while the transport is stopped: where the curve reads 0 there its output
/// is marked silent, and elsewhere it names the value it reads
/// ([`Io::rest_audio`](tutti_graph_node::Io::rest_audio)). A publication of a transport or of a
/// curve wakes it, and so does a queued change of the transport. While the transport plays it never reports, whatever the curve reads: the song
/// reaches the next point with nothing published, and nothing else would wake the node.
///
/// # The transport's rate
///
/// `prepare` refuses a transport that counts frames at another rate than the graph's
/// ([`TransportRateError`](crate::TransportRateError)), and one published later is counted in
/// [`transport_losses`](AutomationControls::transport_losses) and not followed. While it is, the node holds the last value it
/// wrote, as it does at a stop: a control stays where it is and does not jump.
///
/// Each change queued on the transport ([`Transport::next_change`]) is followed on its frame. One published after the
/// node rendered that frame is followed from the next one, a beat between them not given, and is counted in
/// [`transport_losses`](AutomationControls::transport_losses) as lost. So an app gives [`Machine::command`](tutti_timeline::Machine::command) the
/// first frame no node has rendered: the frames rendered, and the graph's output latency after them.
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_modulation::tutti_timeline::Transport;
/// use tutti_nodes_modulation::{Automation, Breakpoint, BreakpointCurve, Law, Publisher};
/// use tutti_tempo::TempoMap;
/// use tutti_units::{Beat, Bpm, SampleRate, Samples};
///
/// let transport = Publisher::new(Transport::new(
///     TempoMap::constant(Bpm::new(120.0).unwrap()),
///     Default::default(),
///     SampleRate::HZ_48000,
///     Samples::new(512),
/// ));
/// let point = |at, value| Breakpoint { at: Beat::new(at), value, to_next: Law::Linear };
/// let rise = BreakpointCurve::try_from(vec![point(0.0, 0.0), point(4.0, 1.0)])?;
/// let (mut automation, controls) = Automation::<f32>::new(&transport, rise);
/// let (declaration, _processor) = prepare_alone(&mut automation, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_outputs().len(), 1);
/// controls.curve.publish(BreakpointCurve::default());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Automation<F> {
    transport: Publisher<Transport>,
    curve: Publisher<BreakpointCurve>,
    transport_losses: SharedCounter<Losses>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Automation<F> {
    /// A node that plays `curve` under what `transport` publishes, and its handle.
    #[must_use]
    pub fn new(
        transport: &Publisher<Transport>,
        curve: BreakpointCurve,
    ) -> (Self, AutomationControls) {
        let controls = AutomationControls {
            curve: Publisher::new(curve),
            transport_losses: SharedCounter::new(),
        };
        let node = Self {
            transport: transport.clone(),
            curve: controls.curve.clone(),
            transport_losses: controls.transport_losses.clone(),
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
        let mut curve = Published::new(&self.curve, cx);
        let mut hint = 0;
        let last = transport.read(Frame::ZERO..Frame::ZERO, |transport| {
            transport.map_or(0.0, |transport| {
                let beat = transport.at(Frame::ZERO).position_at(Frame::ZERO).beat;
                curve.read(|curve| curve.value_at(beat, &mut hint))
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
    curve: Published<BreakpointCurve>,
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
                curve.read(|curve| {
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
        self.transport.wakes(first, frames) || self.curve.written()
    }
}
