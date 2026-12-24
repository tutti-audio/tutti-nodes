//! The automation node.

use arc_lend::Publisher;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::BreakpointCurve;
use tutti_graph_node::{
    AudioOutput, Cells, Declaration, Io, Node, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_control::{Ports, Published};
use tutti_timeline::{Playback, Transport};
use tutti_units::Frame;

/// The cell an app publishes through to change what an [`Automation`] plays; clones share it.
#[derive(Clone, Debug)]
pub struct AutomationControls {
    /// The curve played. One published in place of it is swapped whole at the start of the next
    /// call. A publish allocates and frees: not for the audio thread.
    pub curve: Publisher<BreakpointCurve>,
}

/// Plays a `tutti_dsp_interpolation::BreakpointCurve` against the song position of a published
/// transport: the automation of a control, as a mono control signal.
///
/// Every frame has the curve's value at the beat the transport reads at the frame the sample comes
/// out at ([`Io::output_frame`]), so it follows a change of tempo, a loop wrap and a seek on their
/// frames. A stopped transport gives the value at the beat it stands on. The transport must count
/// its frames at the graph's rate.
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
/// A skipped node's output reads as zeros, so the node reports idle only when its output is
/// exactly 0 and stays 0 until a publication: the transport is stopped and the curve's value at
/// its beat is 0. A publication of a transport or of a curve wakes it. While the transport plays it
/// never reports, whatever the curve reads: the song reaches the next point with nothing published,
/// and nothing else would wake the node.
///
/// # Example
///
/// ```
/// use tutti_graph_node::{Node, RenderConfig};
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
/// let (declaration, _processor) = automation.prepare(&RenderConfig::default())?;
/// assert_eq!(declaration.audio_outputs().len(), 1);
/// controls.curve.publish(BreakpointCurve::default());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Automation<F> {
    transport: Publisher<Transport>,
    curve: Publisher<BreakpointCurve>,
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
        };
        let node = Self {
            transport: transport.clone(),
            curve: controls.curve.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for Automation<F> {
    fn prepare(
        &mut self,
        _config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let out = ports.audio_output(ChannelMap::MONO);
        let processor = AutomationProcessor {
            transport: Published::new(self.transport.reader()),
            curve: Published::new(self.curve.reader()),
            hint: 0,
            out,
        };
        Ok(ports.finish(processor))
    }

    fn collect(&self, cells: &mut Cells<'_>) {
        cells.add(&self.transport);
        cells.add(&self.curve);
    }
}

struct AutomationProcessor {
    transport: Published<Transport>,
    curve: Published<BreakpointCurve>,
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
            hint,
            out,
        } = self;
        let mut at_zero = false;
        {
            let (_, mut outputs) = io.audio();
            let mut output = outputs.get_mut(*out);
            let samples = &mut output.plane_mut(0)[..frames.get()];
            transport.read(|transport| {
                curve.read(|curve| {
                    let mut value_at = |frame: u64| {
                        curve.value_at(transport.position_at(Frame::new(frame)).beat, hint)
                    };
                    match transport.playback() {
                        Playback::Stopped { .. } => {
                            let value = value_at(first.get());
                            at_zero = value == 0.0;
                            samples.fill(F::from_design(value));
                        }
                        Playback::Playing { .. } => {
                            for (frame, y) in (first.get()..).zip(samples) {
                                *y = F::from_design(value_at(frame));
                            }
                        }
                    }
                });
            });
        }
        if at_zero {
            // Also turns a -0 into the +0 a skipped node reads as.
            io.silence_audio_output(*out);
            io.report_idle();
        }
    }

    fn wakes(&mut self) -> bool {
        self.transport.written() || self.curve.written()
    }
}
