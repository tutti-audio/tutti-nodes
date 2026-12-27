//! The two convolution nodes and the processor they share.

use crate::ResponseRefused;
use crate::response::Response;
use crate::swap::{ResponseHandle, ResponseRunner, ResponseSlot, Swap};
use crate::{ImpulseResponse, MatrixImpulseResponse, ResponseError};
use tutti_buffers::{Block, ChannelMap, Float};
use tutti_dsp_fir::FftFloat;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::Ports;
use tutti_nodes_idle::Idle;
use tutti_param::Controls;
use tutti_units::{Frame, Samples, Tail};

/// What a [`Convolver`] or a [`MatrixConvolver`] is changed with. Clones change the same node.
///
/// `R` is the kind of response: an [`ImpulseResponse`] for the one, a [`MatrixImpulseResponse`] for
/// the other.
#[derive(Debug, Controls)]
pub struct ConvolverControls<R: Response = ImpulseResponse<f32>> {
    /// The response that the node plays. See [`ResponseHandle::set`] to replace it.
    #[controls(skip)]
    pub response: ResponseHandle<R>,
}

impl<R: Response> Clone for ConvolverControls<R> {
    fn clone(&self) -> Self {
        Self {
            response: self.response.clone(),
        }
    }
}

/// Plays each channel of a signal through an impulse response: a cabinet, a filter, an equalizer.
///
/// Every channel can share one response or have its own, and no channel reaches another. For paths
/// between channels use [`MatrixConvolver`].
///
/// The output is the convolution alone. Set its level with a gain node after it, and mix in the
/// original in the graph.
///
/// # Examples
///
/// One click in, and the taps come out:
///
/// ```
/// use tutti_buffers::{ChannelMap, Planes};
/// use tutti_nodes_convolution::{Convolver, ImpulseResponse, Partitioning, Swap};
/// use tutti_units::SampleRate;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let taps = [1.0f32, 0.5];
/// let response = ImpulseResponse::new(
///     &Planes::mono(&taps),
///     SampleRate::HZ_48000,
///     Partitioning::default(),
/// )?;
/// let (mut node, _controls) =
///     Convolver::<f32>::new(ChannelMap::MONO, response, Swap::default())?;
///
/// let mut rig = NodeRig::prepare(&mut node, RenderConfig::default())?;
/// let [signal] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0)[0] = 1.0; // the click
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), start)?;
///
/// let heard = rig.audio_output(out).plane(0);
/// assert!((heard[0] - 1.0).abs() < 1e-5);
/// assert!((heard[1] - 0.5).abs() < 1e-5);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// The [crate page](crate#examples) has one in a graph, given a new response while it plays.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio output 0 | the convolution, with the same channels |
///
/// # Latency, tail and idle
///
/// The node's latency is the response's ([`ImpulseResponse::latency`]), and every response it takes
/// must have the same. It rests once its input has been silent for the response's tail. See
/// [Resting and skipping](crate#resting-and-skipping).
///
/// A new response given after the old one has rung out starts at once, with no fade.
#[derive(Debug)]
pub struct Convolver<F: Float + FftFloat> {
    map: ChannelMap,
    slot: ResponseSlot<ImpulseResponse<F>>,
}

impl<F: Float + FftFloat> Convolver<F> {
    /// Creates a convolver of the channels `map` that plays `response`, and the controls that
    /// replace it.
    ///
    /// See [`Convolver`] for an example.
    ///
    /// # Errors
    ///
    /// Returns [`ResponseError::Refused`] if the response has another number of channels than
    /// `map`, unless it has one, which every channel then shares.
    pub fn new(
        map: ChannelMap,
        response: ImpulseResponse<F>,
        swap: Swap,
    ) -> Result<(Self, ConvolverControls<ImpulseResponse<F>>), ResponseError> {
        let (slot, response) = ResponseSlot::new(map.channels(), response, swap)?;
        Ok((Self { map, slot }, ConvolverControls { response }))
    }
}

impl<F: Float + FftFloat> Node<F> for Convolver<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        prepare(&mut self.slot, cx, self.map, self.map)
    }
}

/// A convolver where every input reaches every output, each path with its own response.
///
/// Output `o` is the sum over the inputs `i` of input `i` through the response of the path
/// `(i, o)`. Use it for true stereo, for turning ambisonics into headphone sound, or to cancel the
/// crosstalk of two loudspeakers.
///
/// # Examples
///
/// A click on the left of a true stereo response comes out of both sides:
///
/// ```
/// use tutti_buffers::{ChannelCount, ChannelMap, Planes};
/// use tutti_nodes_convolution::{MatrixConvolver, MatrixImpulseResponse, Partitioning, Swap};
/// use tutti_units::SampleRate;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// // Four paths of two frames: left to left, left to right, right to left, right to right.
/// let taps = [1.0f32, 0.0, 0.0, 0.3, 0.0, 0.3, 1.0, 0.0];
/// let response = MatrixImpulseResponse::<f32>::new(
///     ChannelCount::STEREO,
///     ChannelCount::STEREO,
///     &Planes::new(&taps, ChannelCount::clamped(4))?,
///     SampleRate::HZ_48000,
///     Partitioning::default(),
/// )?;
/// let (mut node, _controls) = MatrixConvolver::new(
///     ChannelMap::STEREO,
///     ChannelMap::STEREO,
///     response,
///     Swap::default(),
/// )?;
///
/// let mut rig = NodeRig::prepare(&mut node, RenderConfig::default())?;
/// let [signal] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0)[0] = 1.0; // left only
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), start)?;
///
/// let heard = rig.audio_output(out);
/// assert!((heard.plane(0)[0] - 1.0).abs() < 1e-5); // straight to the left
/// assert!((heard.plane(1)[1] - 0.3).abs() < 1e-5); // and, later, to the right
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the input channels given to [`new`](Self::new) |
/// | audio output 0 | the convolution, with the output channels |
///
/// The response, latency, tail and resting work as for [`Convolver`].
#[derive(Debug)]
pub struct MatrixConvolver<F: Float + FftFloat> {
    input: ChannelMap,
    output: ChannelMap,
    slot: ResponseSlot<MatrixImpulseResponse<F>>,
}

impl<F: Float + FftFloat> MatrixConvolver<F> {
    /// Creates a matrix convolver from `input` channels to `output` channels that plays `response`,
    /// and the controls that replace it.
    ///
    /// See [`MatrixConvolver`] for an example.
    ///
    /// # Errors
    ///
    /// Returns [`ResponseError::Refused`] if the response's inputs and outputs are not those of the
    /// maps.
    pub fn new(
        input: ChannelMap,
        output: ChannelMap,
        response: MatrixImpulseResponse<F>,
        swap: Swap,
    ) -> Result<(Self, ConvolverControls<MatrixImpulseResponse<F>>), ResponseError> {
        if response.inputs() != input.channels() || response.outputs() != output.channels() {
            return Err(ResponseRefused::Channels {
                inputs: input.channels(),
                outputs: output.channels(),
                found_inputs: response.inputs(),
                found_outputs: response.outputs(),
            }
            .into());
        }
        let (slot, response) = ResponseSlot::new(input.channels(), response, swap)?;
        Ok((
            Self {
                input,
                output,
                slot,
            },
            ConvolverControls { response },
        ))
    }
}

impl<F: Float + FftFloat> Node<F> for MatrixConvolver<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        prepare(&mut self.slot, cx, self.input, self.output)
    }
}

/// What preparing a node gives: its declaration and its processor.
type Prepared<F> = (Declaration, Box<dyn Processor<F>>);

/// The declaration and the processor of a node over `slot`.
fn prepare<R: Response>(
    slot: &mut ResponseSlot<R>,
    cx: &mut PrepareContext<'_>,
    input: ChannelMap,
    output: ChannelMap,
) -> Result<Prepared<R::Float>, PrepareError> {
    let runner = slot.prepare(cx)?;
    let mut ports = Ports::new();
    let signal = ports.audio_input(input);
    let out = ports.audio_output(output);
    ports.set_latency(slot.latency());
    Ok(ports.finish(Convolving {
        runner,
        idle: Idle::new(Tail::Unknown),
        signal,
        out,
    }))
}

struct Convolving<R: Response> {
    runner: ResponseRunner<R>,
    idle: Idle,
    signal: AudioInput,
    out: AudioOutput,
}

impl<R: Response> Processor<R::Float> for Convolving<R> {
    fn process(&mut self, io: &mut Io<'_, '_, R::Float>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        let skipped = self.idle.start_block(first, frames);
        let idle = &mut self.idle;
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal);
            let input = inputs.get(self.signal);
            let finite = quiet
                || (0..input.channels().count()).all(|c| {
                    input
                        .plane(c)
                        .iter()
                        .all(|&x| Into::<f64>::into(x).is_finite())
                });
            let mut output = outputs.get_mut(self.out);
            self.runner.process_block(first, skipped, |lent| {
                let ran = Block::new(input, output.reborrow())
                    .is_ok_and(|mut block| lent.process(&mut block).is_ok());
                if !ran {
                    output.silence();
                }
                if !finite {
                    lent.reset();
                }
                idle.set_tail(lent.tail(Idle::FLOOR));
                idle.set_ramping(lent.is_fading());
            });
        }
        if self.idle.rest(quiet, frames, || self.runner.reset()) {
            io.report_idle();
        }
    }

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        self.runner.wakes()
    }
}
