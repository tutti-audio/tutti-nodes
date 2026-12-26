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

/// The knobs of a [`ConvolutionReverb`], and the recording of its room.
///
/// Clones are the same knobs. A knob keeps what you wrote. The node limits it to its range when it
/// reads it.
///
/// `R` is the kind of recording: an [`ImpulseResponse`] from [`new`](ConvolutionReverb::new), or a
/// [`MatrixImpulseResponse`] from [`from_matrix`](ConvolutionReverb::from_matrix).
#[derive(Debug, Controls)]
pub struct ConvolutionReverbControls<R: Response = ImpulseResponse<f32>> {
    /// The impulse response that the node plays. See [`ResponseHandle::set`] to replace it.
    #[controls(skip)]
    pub response: ResponseHandle<R>,
    /// The gap before the room, 0 to [`MAX_PRE_DELAY`](crate::MAX_PRE_DELAY).
    ///
    /// A control input adds seconds.
    pub pre_delay: Param<Seconds>,
    /// The width of the echoes' stereo image: 0 is mono, 1 the recording's own.
    ///
    /// It goes up to [`WIDTH_MAX`](crate::WIDTH_MAX) and has a say only when the output is stereo.
    /// A control input adds to it.
    pub width: Param<StereoWidth>,
    /// The level of the echoes in decibels, starting at 0.
    ///
    /// It goes from [`WET_MIN`] to [`WET_MAX`]. A control input adds decibels.
    pub wet: Param<Db>,
    /// The level of the original in the output, starting at [`WET_MIN`], which is silence.
    ///
    /// It has the range of the wet level. A control input adds decibels.
    pub dry: Param<Db>,
}

impl<R: Response> Clone for ConvolutionReverbControls<R> {
    fn clone(&self) -> Self {
        Self {
            response: self.response.clone(),
            pre_delay: self.pre_delay.clone(),
            width: self.width.clone(),
            wet: self.wet.clone(),
            dry: self.dry.clone(),
        }
    }
}

/// The reverb of a real room, from a recording of how it answers a click.
///
/// That recording is the room's *impulse response*. Convolution plays it back for every sample of
/// the input. You can replace it while the node plays, through
/// [`ConvolutionReverbControls::response`].
///
/// With an [`ImpulseResponse`] each channel keeps to itself ([`new`](Self::new)). With a
/// [`MatrixImpulseResponse`] every input reaches every output, for *true stereo* or for a mono
/// sound in a stereo room ([`from_matrix`](Self::from_matrix)).
///
/// The original can be mixed into the output with the `dry` knob. It is not pre-delayed, and a mono
/// input appears in both channels of a stereo output. Output channel `c` takes input channel `c`,
/// wrapping round when there are fewer inputs.
///
/// # Examples
///
/// A tiny room of two echoes, and one click in:
///
/// ```
/// use tutti_buffers::{ChannelMap, Planes};
/// use tutti_nodes_convolution::{ImpulseResponse, Partitioning, Swap};
/// use tutti_nodes_reverb::ConvolutionReverb;
/// use tutti_units::SampleRate;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let room = [0.0f32, 0.6, 0.0, 0.3];
/// let response = ImpulseResponse::new(
///     &Planes::mono(&room),
///     SampleRate::HZ_48000,
///     Partitioning::default(),
/// )?;
/// let (mut reverb, _knobs) =
///     ConvolutionReverb::<f32>::new(ChannelMap::MONO, response, Swap::default())?;
///
/// let mut rig = NodeRig::prepare(&mut reverb, RenderConfig::default())?;
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<4>()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0)[0] = 1.0; // the click
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), start)?;
///
/// let heard = rig.audio_output(out).plane(0);
/// assert!((heard[1] - 0.6).abs() < 1e-5);
/// assert!((heard[3] - 0.3).abs() < 1e-5);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the input's channels |
/// | audio input 1 | the pre-delay control input, mono: seconds |
/// | audio input 2 | the width control input, mono (only when the output is stereo) |
/// | the next two | the wet and dry control inputs, mono: decibels |
/// | audio output 0 | the output, with the output's channels |
///
/// A mono output has no width input.
///
/// # Latency, tail and idle
///
/// The node has no latency, and refuses a response that would give it one: the dry signal would not
/// share it. It rests once its input has been silent for the response and the pre-delay, to 120 dB
/// down, and it does not rest during a change of response. A new response wakes it.
///
/// A block with a NaN or an infinity in its input is passed on, and the node then forgets what it
/// heard.
#[derive(Debug)]
pub struct ConvolutionReverb<F: Float + FftFloat, R: Response<Float = F> = ImpulseResponse<F>> {
    input: ChannelMap,
    output: ChannelMap,
    cells: Cells,
    dry: Param<Db>,
    slot: ResponseSlot<R>,
}

impl<F: Float + FftFloat> ConvolutionReverb<F> {
    /// Creates a reverb where each channel of `map` goes through the response, and its knobs and
    /// handle.
    ///
    /// A response of one channel serves every channel; otherwise it has one channel for each
    /// channel of `map`. See [`ConvolutionReverb`] for an example.
    ///
    /// # Errors
    ///
    /// Returns [`ResponseError::Refused`] if the response has another number of channels, or has a
    /// latency.
    pub fn new(
        map: ChannelMap,
        response: ImpulseResponse<F>,
        swap: Swap,
    ) -> Result<(Self, ConvolutionReverbControls<ImpulseResponse<F>>), ResponseError> {
        let latency = response.latency();
        Self::build(map, map, latency, response, swap)
    }
}

impl<F: Float + FftFloat> ConvolutionReverb<F, MatrixImpulseResponse<F>> {
    /// Creates a reverb from `input` channels to `output` channels, and its knobs.
    ///
    /// `response` has a path from every input to every output.
    ///
    /// # Errors
    ///
    /// Returns [`ResponseError::Refused`] if the response's inputs and outputs are not those of the
    /// maps, or if it has a latency.
    ///
    /// # Examples
    ///
    /// A mono source in a stereo room, a different echo on each side:
    ///
    /// ```
    /// use tutti_buffers::{ChannelCount, ChannelMap, Planes};
    /// use tutti_nodes_convolution::{MatrixImpulseResponse, Partitioning, Swap};
    /// use tutti_nodes_reverb::ConvolutionReverb;
    /// use tutti_units::SampleRate;
    ///
    /// // Two paths of two frames: to the left, then to the right.
    /// let taps = [0.0f32, 0.5, 0.5, 0.0];
    /// let response = MatrixImpulseResponse::<f32>::new(
    ///     ChannelCount::MONO,
    ///     ChannelCount::STEREO,
    ///     &Planes::new(&taps, ChannelCount::STEREO)?,
    ///     SampleRate::HZ_48000,
    ///     Partitioning::default(),
    /// )?;
    /// let room = ConvolutionReverb::from_matrix(
    ///     ChannelMap::MONO,
    ///     ChannelMap::STEREO,
    ///     response,
    ///     Swap::default(),
    /// );
    /// assert!(room.is_ok());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn from_matrix(
        input: ChannelMap,
        output: ChannelMap,
        response: MatrixImpulseResponse<F>,
        swap: Swap,
    ) -> Result<(Self, ConvolutionReverbControls<MatrixImpulseResponse<F>>), ResponseError> {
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
    ) -> Result<(Self, ConvolutionReverbControls<R>), ResponseError> {
        // The dry signal is not delayed, so the wet one must not be either.
        if latency != Latency::ZERO {
            return Err(ResponseRefused::Latency {
                latency: Latency::ZERO,
                found: latency,
            }
            .into());
        }
        let (slot, response) = ResponseSlot::new(input.channels(), response, swap)?;
        let cells = Cells::new(output.channels().count() == 2);
        let controls = ConvolutionReverbControls {
            response,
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
        Ok((node, controls))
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
