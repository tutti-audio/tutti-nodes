//! A pass-through node with one fault of choice.

use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_contract::{Instance, Shape};
use tutti_units::{Latency, Samples};

/// The audio ports of a probe: a signal, a control input and an output, all mono.
pub(crate) const SHAPE: Shape = Shape {
    signals: 1,
    controls: 1,
};

/// What a probe does wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fault {
    /// Nothing: `y = x`.
    None,
    /// `y = x`, and it reports idle while its input is silent.
    ReportsIdle,
    /// The last frame of each block is left as it was.
    LeavesTheLastFrameUnwritten,
    /// `y = 0.5 y + x`: a NaN in `x` stays in `y`.
    LatchesNan,
    /// `y` is `x` one frame late, with no latency declared.
    DelaysWithoutDeclaring,
    /// Five frames of latency declared, and none delivered.
    DeclaresWithoutDelaying,
    /// `y` is the running sum of `x`, which it reports idle on silence while keeping.
    KeepsItsSumWhileIdle,
    /// Panics on an input that is infinite, so a check that feeds infinity is seen to deliver it.
    PanicsOnInfinity,
    /// `y = x`, plus a little when the control input is not flagged silent.
    ReadsTheSilenceFlag,
    /// `y = x` unless the control input is not flagged silent, then the output is `x` plus the
    /// control: an input of zeros moves nothing, so this one is honest.
    AddsTheControl,
    /// `y = x` plus a little that grows with the frame's index in its block, so the output
    /// depends on where the stream is cut.
    DependsOnTheCut,
    /// `y = x`, plus a little in `f32` only.
    CoarseAtF32,
    /// `y = x`, but a silent signal is answered by marking the output silent and writing nothing,
    /// which the renderer reads as zeros.
    MarksSilenceWithoutWriting,
}

pub(crate) struct Probe {
    pub(crate) fault: Fault,
}

struct ProbeProcessor<F> {
    fault: Fault,
    signal: AudioInput,
    control: AudioInput,
    out: AudioOutput,
    state: F,
}

impl<F: Float> Node<F> for Probe {
    fn prepare(
        &mut self,
        _config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let latency = if self.fault == Fault::DeclaresWithoutDelaying {
            Latency::new(Samples::new(5)).expect("a latency")
        } else {
            Latency::ZERO
        };
        let mut ports = Declaration::new();
        ports.set_latency(latency);
        let signal = ports.audio_input(ChannelMap::MONO);
        let control = ports.audio_input(ChannelMap::MONO);
        let out = ports.audio_output(ChannelMap::MONO);
        let processor = ProbeProcessor {
            fault: self.fault,
            signal,
            control,
            out,
            state: F::ZERO,
        };
        Ok((ports, Box::new(processor)))
    }
}

impl<F: Float> Processor<F> for ProbeProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (signal_silent, control_silent);
        {
            let (inputs, mut outputs) = io.audio();
            signal_silent = inputs.is_silent(self.signal);
            control_silent = inputs.is_silent(self.control);
            let x = inputs.get(self.signal);
            let control = inputs.get(self.control);
            let mut y = outputs.get_mut(self.out);
            let frames = x.frames().get();
            let written = match self.fault {
                Fault::LeavesTheLastFrameUnwritten => frames.saturating_sub(1),
                Fault::MarksSilenceWithoutWriting if signal_silent => 0,
                _ => frames,
            };
            for i in 0..written {
                let input = x.plane(0)[i];
                y.plane_mut(0)[i] = match self.fault {
                    Fault::PanicsOnInfinity
                        if !input.is_finite()
                            && Into::<f64>::into(input) == Into::<f64>::into(input) =>
                    {
                        panic!("an infinite input")
                    }
                    Fault::LatchesNan => {
                        self.state = F::lit(0.5) * self.state + input;
                        self.state
                    }
                    Fault::DelaysWithoutDeclaring => {
                        let out = self.state;
                        self.state = input;
                        out
                    }
                    Fault::KeepsItsSumWhileIdle => {
                        self.state += input;
                        self.state
                    }
                    Fault::ReadsTheSilenceFlag if !control_silent => input + F::lit(1e-3),
                    Fault::AddsTheControl => input + control.plane(0)[i],
                    Fault::DependsOnTheCut => input + F::from_design(1e-3 * i as f64),
                    Fault::CoarseAtF32 if size_of::<F>() == 4 => input + F::lit(1e-3),
                    _ => input,
                };
            }
        }
        if self.fault == Fault::MarksSilenceWithoutWriting && signal_silent {
            io.silence_audio_output(self.out);
        }
        if matches!(self.fault, Fault::ReportsIdle | Fault::KeepsItsSumWhileIdle) && signal_silent {
            io.report_idle();
        }
    }
}

/// A fresh instance of a probe with `fault`.
pub(crate) fn instance<F: Float>(fault: Fault) -> Instance<F> {
    Instance::new(Probe { fault })
}
