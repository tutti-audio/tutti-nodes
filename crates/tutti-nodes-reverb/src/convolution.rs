//! The convolution reverb node.

use crate::stage::{Cells, GRID, Reading, Stage, WET_MAX, WET_MIN, amplitude, read};
use tutti_buffers::{ChannelCount, ChannelMap, Float, Planes, PlanesMut};
use tutti_dsp_interpolation::{Offset, Ramp};
use tutti_graph_node::{
    AudioInput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports};
use tutti_nodes_convolution::{
    FftFloat, ImpulseResponse, MatrixImpulseResponse, Response, ResponseError, ResponseHandle,
    ResponseRefused, ResponseRunner, ResponseSlot, Swap,
};
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param};
use tutti_units::{Db, Frame, Latency, Samples, Seconds, StereoWidth, Tail};

/// The cells an app writes to move a [`ConvolutionReverb`]; clones share the cells.
///
/// Each control is kept in its range where the reverb reads it, after the control input has moved
/// it; a cell keeps what was written.
#[derive(Clone, Debug, Controls)]
pub struct ConvolutionReverbControls {
    /// The pre-delay, `0` to [`MAX_PRE_DELAY`](crate::MAX_PRE_DELAY), before the convolution. A
    /// control input adds seconds.
    pub pre_delay: Param<Seconds>,
    /// The width of the stereo image of the wet signal, `0` (mono) to
    /// [`WIDTH_MAX`](crate::WIDTH_MAX); `1` leaves the response's own. It is read only when the
    /// output is stereo. A control input adds to it.
    pub width: Param<StereoWidth>,
    /// The level of the wet signal in decibels, [`WET_MIN`] (silence) to
    /// [`WET_MAX`], starting at 0 dB. A control input adds decibels.
    pub wet: Param<Db>,
    /// The level of the dry signal in the output, with the range of the wet level, starting at
    /// [`WET_MIN`]: a reverb on a send has no dry signal. A control input adds
    /// decibels.
    pub dry: Param<Db>,
}

/// A convolution reverb as a node: the signal through a pre-delay and the impulse response of a
/// room, at a wet level and a width, with the dry signal beside it.
///
/// The convolution is `tutti-nodes-convolution`'s, so the node takes a new response while it
/// renders, through the [`ResponseHandle`] it is made with. Over an [`ImpulseResponse`] each channel
/// keeps to itself (a mono or a stereo reverb, [`new`](Self::new)); over a
/// [`MatrixImpulseResponse`] every input reaches every output (true stereo, or a mono signal into a
/// stereo room, [`from_matrix`](Self::from_matrix)).
///
/// The dry signal is not pre-delayed. Output channel `c` takes input channel `c` modulo the input's
/// width, so a mono input is in both channels of a stereo output.
///
/// # Ports
///
/// 1. audio input 0: the signal, of the input map;
/// 2. audio input 1: the pre-delay control input, mono, an offset in seconds;
/// 3. audio input 2: the width control input, mono, an offset added to the width, when the output
///    is stereo;
/// 4. the next two audio inputs: the wet and dry control inputs, mono, offsets in decibels;
/// 5. audio output 0: the output, of the output map.
///
/// # Latency, tail and idle
///
/// The node has no latency: a response with a latency, which the dry signal would not share, is
/// refused. With the signal and every control input silent it reports idle once the response's tail
/// to the idle floor of 120 dB and the longest the pre-delay can be at present have run, clearing
/// the convolver and the pre-delay in that call. It does not report during a fade. A write to a
/// cell and a published response wake it, and it plays as the same reverb called through the
/// silence does.
///
/// A block with a NaN or an infinity in its input is passed on and the state cleared after it.
///
/// # Example
///
/// ```
/// use tutti_buffers::{ChannelMap, Planes};
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_convolution::{ImpulseResponse, Partitioning, Swap};
/// use tutti_nodes_reverb::ConvolutionReverb;
/// use tutti_units::{Db, SampleRate, Seconds};
///
/// let room = [0.0f32, 0.6, 0.0, 0.3];
/// let response =
///     ImpulseResponse::new(&Planes::mono(&room), SampleRate::HZ_48000, Partitioning::default())?;
/// let (mut reverb, controls, _handle) =
///     ConvolutionReverb::<f32>::new(ChannelMap::STEREO, response, Swap::default())?;
/// controls.pre_delay.store(Seconds::new(0.02));
/// controls.dry.store(Db::new(0.0));
/// controls.wet.store(Db::new(-9.0));
/// let (declaration, _processor) = prepare_alone(&mut reverb, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 5);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct ConvolutionReverb<F: Float + FftFloat, R: Response<Float = F> = ImpulseResponse<F>> {
    input: ChannelMap,
    output: ChannelMap,
    cells: Cells,
    dry: Param<Db>,
    slot: ResponseSlot<R>,
}

impl<F: Float + FftFloat> ConvolutionReverb<F> {
    /// A reverb over a signal of `map`, each channel convolved with its own path of `response` or
    /// all with the one, the cells that move it and the handle that publishes new responses.
    ///
    /// # Errors
    ///
    /// [`ResponseError::Refused`] for a response of another width than one or `map`'s, or with a
    /// latency.
    pub fn new(
        map: ChannelMap,
        response: ImpulseResponse<F>,
        swap: Swap,
    ) -> Result<
        (
            Self,
            ConvolutionReverbControls,
            ResponseHandle<ImpulseResponse<F>>,
        ),
        ResponseError,
    > {
        let latency = response.latency();
        Self::build(map, map, latency, response, swap)
    }
}

impl<F: Float + FftFloat> ConvolutionReverb<F, MatrixImpulseResponse<F>> {
    /// A reverb from a signal of `input` to one of `output`, over the matrix of `response`, the cells
    /// that move it and the handle that publishes new responses.
    ///
    /// # Errors
    ///
    /// [`ResponseError::Refused`] for a response whose inputs and outputs are not the maps', or with a
    /// latency.
    pub fn from_matrix(
        input: ChannelMap,
        output: ChannelMap,
        response: MatrixImpulseResponse<F>,
        swap: Swap,
    ) -> Result<
        (
            Self,
            ConvolutionReverbControls,
            ResponseHandle<MatrixImpulseResponse<F>>,
        ),
        ResponseError,
    > {
        if response.outputs() != output.channels() {
            return Err(wrong_outputs(output.channels(), response.outputs()));
        }
        let latency = response.latency();
        Self::build(input, output, latency, response, swap)
    }
}

/// The refusal of a response of `found` outputs in a reverb of `outputs`.
fn wrong_outputs(outputs: ChannelCount, found: ChannelCount) -> ResponseError {
    ResponseRefused::Channels {
        inputs: outputs,
        outputs,
        found_inputs: found,
        found_outputs: found,
    }
    .into()
}

impl<F: Float + FftFloat, R: Response<Float = F>> ConvolutionReverb<F, R> {
    fn build(
        input: ChannelMap,
        output: ChannelMap,
        latency: Latency,
        response: R,
        swap: Swap,
    ) -> Result<(Self, ConvolutionReverbControls, ResponseHandle<R>), ResponseError> {
        // The dry signal is not delayed, so the wet one must not be either.
        if latency != Latency::ZERO {
            return Err(ResponseRefused::Latency {
                latency: Latency::ZERO,
                found: latency,
            }
            .into());
        }
        let (slot, handle) = ResponseSlot::new(input.channels(), response, swap)?;
        let cells = Cells::new(output.channels().count() == 2);
        let controls = ConvolutionReverbControls {
            pre_delay: cells.pre_delay.clone(),
            width: cells.width.clone(),
            wet: cells.wet.clone(),
            dry: Param::new(WET_MIN),
        };
        let node = Self {
            input,
            output,
            cells,
            dry: controls.dry.clone(),
            slot,
        };
        Ok((node, controls, handle))
    }
}

impl<F: Float + FftFloat, R: Response<Float = F>> Node<F> for ConvolutionReverb<F, R> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let config = cx.config();
        let runner = self.slot.prepare(cx)?;
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.input);
        let stage = Stage::declare(&mut ports, &self.cells, self.input, self.output, config);
        let dry = Control::declare(
            &mut ports,
            self.dry.clone(),
            Offset::Linear,
            WET_MIN..=WET_MAX,
        );
        let level = dry.value();
        Ok(ports.finish(Convolving {
            runner,
            stage,
            dry_aimed: DesignedValues::new([level]),
            dry_ramp: Ramp::new(amplitude(level)),
            dry,
            idle: Idle::new(Tail::Unknown),
            signal,
        }))
    }
}

struct Convolving<F: Float, R: Response<Float = F>> {
    runner: ResponseRunner<R>,
    stage: Stage<F>,
    dry: Control<Db>,
    dry_aimed: DesignedValues<1>,
    dry_ramp: Ramp<f64>,
    idle: Idle,
    signal: AudioInput,
}

/// Aims the dry level at its control where `reading` says.
fn aim_dry<F: Float>(
    dry: &Control<Db>,
    designed: &mut DesignedValues<1>,
    ramp: &mut Ramp<f64>,
    reading: Reading<'_, '_, '_, F>,
) {
    let level = read(dry, reading);
    if designed.update([level]) {
        ramp.retarget_in(amplitude(level), Samples::new(GRID));
    }
}

/// Adds the dry signal at the levels of `ramp`'s next frames to `output`.
fn add_dry<F: Float>(ramp: &mut Ramp<f64>, input: Planes<'_, F>, mut output: PlanesMut<'_, F>) {
    let level = ramp.block(input.frames());
    for c in 0..output.channels().count() {
        let dry = input.plane(c % input.channels().count());
        for (n, (y, &x)) in output.plane_mut(c).iter_mut().zip(dry).enumerate() {
            *y += F::from_design(level.value_at(n) * Into::<f64>::into(x));
        }
    }
}

impl<F: Float, R: Response<Float = F>> Processor<F> for Convolving<F, R> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past graph frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        let skipped = self.idle.start_block(first, frames);
        let Self {
            runner,
            stage,
            dry,
            dry_aimed,
            dry_ramp,
            idle,
            signal,
        } = self;
        if adding {
            stage.aim(None);
            aim_dry::<F>(dry, dry_aimed, dry_ramp, None);
            stage.jump();
            dry_ramp.jump_to_target();
        }
        // The ramps move on over the frames skipped before a cell is read.
        stage.advance(skipped);
        dry_ramp.advance(skipped);
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(*signal) && stage.is_silent(&inputs) && dry.is_silent(&inputs);
            let input = inputs.get(*signal);
            let finite = (0..input.channels().count()).all(|c| {
                input
                    .plane(c)
                    .iter()
                    .all(|&x| Into::<f64>::into(x).is_finite())
            });
            let mut output = outputs.get_mut(stage.out());
            runner.process_block(skipped, |lent| {
                for cell in Grid::new(GRID).cells(first, frames) {
                    if cell.on_grid {
                        let reading = Some((&inputs, cell.range.start));
                        stage.aim(reading);
                        aim_dry(dry, dry_aimed, dry_ramp, reading);
                    }
                    stage.run(
                        |block| lent.process(block).is_ok(),
                        &input,
                        &mut output,
                        cell.range.clone(),
                    );
                    add_dry(
                        dry_ramp,
                        input.slice(cell.range.clone()),
                        output.slice_mut(cell.range),
                    );
                }
                if !finite {
                    lent.reset();
                    stage.reset();
                }
                // A response of one tap has no tail of its own, and the pre-delay's line still has one.
                let tail = match lent.tail(Idle::FLOOR) {
                    Tail::None => Tail::Finite(Samples::ZERO),
                    tail => tail,
                };
                idle.set_tail(stage.tail(tail));
                idle.set_ramping(lent.is_fading());
            });
        }
        if idle.rest_runner(
            quiet,
            frames,
            &mut (runner, stage),
            |_| false,
            |(runner, stage)| {
                runner.reset();
                stage.reset();
            },
        ) {
            io.report_idle();
        }
    }

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        self.runner.wakes()
    }
}
