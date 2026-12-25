//! The two convolution nodes and the processor they share.

use crate::response::{Response, wrong_width};
use crate::swap::{ResponseHandle, ResponseRunner, ResponseSlot, Swap};
use crate::{ImpulseResponse, MatrixImpulseResponse, ResponseError};
use tutti_buffers::{Block, ChannelMap, Float};
use tutti_dsp_fir::FftFloat;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::Ports;
use tutti_nodes_idle::Idle;
use tutti_units::{Frame, Samples, Tail};

/// A convolver as a node: each channel of the signal convolved with an impulse response, its own or
/// one shared by all, over `tutti-dsp-fir`'s partitioned convolution. A cabinet, a filter or an
/// equalizer of any taps, and the channels of a room that do not cross.
///
/// The output is the convolution alone: a level is a gain node after it and the blend with the dry
/// signal is the graph's mix.
///
/// # Ports
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio output 0: the convolution, of the same map.
///
/// # The response
///
/// The node is made on an [`ImpulseResponse`] and moves to the ones its [`ResponseHandle`]
/// publishes. The graph must run at the response's rate: `prepare` refuses another, and nothing is
/// resampled.
///
/// # Latency, tail and idle
///
/// The latency is the response's ([`ImpulseResponse::latency`]), the same for every response the
/// node takes. With silent input the node reports idle once the response's tail to the idle floor of
/// 120 dB has run, the longer of the two while it fades, and clears its state in that call. It does
/// not report during a fade.
///
/// A publish wakes a node that reported idle. A response taken once the one in force has rung out
/// starts from silence, with no fade (see [`ResponseHandle`]). The first call after a skip moves the convolver on
/// by the frames skipped, so its partitions stay where those of a convolver that ran the silence
/// are. A block with a NaN or an infinity in its input is passed on and the state cleared after it.
///
/// # Example
///
/// ```
/// use tutti_buffers::{ChannelMap, Planes};
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_convolution::{Convolver, ImpulseResponse, Partitioning, Swap};
/// use tutti_units::SampleRate;
///
/// let response = |taps: &[f32]| {
///     ImpulseResponse::new(&Planes::mono(taps), SampleRate::HZ_48000, Partitioning::default())
/// };
/// let (mut node, mut handle) =
///     Convolver::<f32>::new(ChannelMap::STEREO, response(&[1.0, 0.5])?, Swap::default())?;
/// let (declaration, _processor) = prepare_alone(&mut node, &RenderConfig::default())?;
/// assert!(declaration.latency().is_zero());
/// let published = handle.publish(response(&[0.5])?)?;
/// // Applied once the node has been called and the fade has ended.
/// assert!(!handle.applied().has_reached(published));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Convolver<F: Float + FftFloat> {
    map: ChannelMap,
    slot: ResponseSlot<ImpulseResponse<F>>,
}

impl<F: Float + FftFloat> Convolver<F> {
    /// A convolver over a signal of `map`, on `response`, and the handle that publishes new ones.
    ///
    /// # Errors
    ///
    /// [`ResponseError::Refused`] for a response of more than one channel that is not one per
    /// channel of `map`.
    pub fn new(
        map: ChannelMap,
        response: ImpulseResponse<F>,
        swap: Swap,
    ) -> Result<(Self, ResponseHandle<ImpulseResponse<F>>), ResponseError> {
        let (slot, handle) = ResponseSlot::new(map.channels(), response, swap)?;
        Ok((Self { map, slot }, handle))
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

/// A matrix convolver as a node: output channel `o` is the sum over the input channels `i` of input
/// `i` convolved with the response of the path `(i, o)`. A true stereo reverb or cabinet, the
/// decoding of an ambisonic signal to the ears, a crosstalk canceller.
///
/// # Ports
///
/// 1. audio input 0: the signal, of the input map given to [`new`](Self::new);
/// 2. audio output 0: the convolution, of the output map.
///
/// The response, the latency, the tail, idle and waking are those of [`Convolver`].
///
/// # Example
///
/// ```
/// use tutti_buffers::{ChannelCount, ChannelMap, Planes};
/// use tutti_nodes_convolution::{MatrixConvolver, MatrixImpulseResponse, Partitioning, Swap};
/// use tutti_units::SampleRate;
///
/// // True stereo, two frames a path: [LL, LR, RL, RR].
/// let taps = [1.0f32, 0.0, 0.0, 0.3, 0.0, 0.3, 1.0, 0.0];
/// let response = MatrixImpulseResponse::<f32>::new(
///     ChannelCount::STEREO,
///     ChannelCount::STEREO,
///     &Planes::new(&taps, ChannelCount::clamped(4))?,
///     SampleRate::HZ_48000,
///     Partitioning::default(),
/// )?;
/// let (node, _handle) = MatrixConvolver::new(
///     ChannelMap::STEREO,
///     ChannelMap::STEREO,
///     response,
///     Swap::default(),
/// )?;
/// # let _ = node;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct MatrixConvolver<F: Float + FftFloat> {
    input: ChannelMap,
    output: ChannelMap,
    slot: ResponseSlot<MatrixImpulseResponse<F>>,
}

impl<F: Float + FftFloat> MatrixConvolver<F> {
    /// A matrix convolver from a signal of `input` to one of `output`, on `response`, and the handle
    /// that publishes new ones.
    ///
    /// # Errors
    ///
    /// [`ResponseError::Refused`] for a response whose inputs and outputs are not the maps'.
    pub fn new(
        input: ChannelMap,
        output: ChannelMap,
        response: MatrixImpulseResponse<F>,
        swap: Swap,
    ) -> Result<(Self, ResponseHandle<MatrixImpulseResponse<F>>), ResponseError> {
        if response.outputs() != output.channels() {
            return Err(wrong_width(output.channels(), response.outputs()).into());
        }
        let (slot, handle) = ResponseSlot::new(input.channels(), response, swap)?;
        Ok((
            Self {
                input,
                output,
                slot,
            },
            handle,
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
            self.runner.process_block(skipped, |lent| {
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
