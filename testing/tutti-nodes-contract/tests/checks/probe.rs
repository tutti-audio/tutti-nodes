//! A pass-through node with one fault of choice.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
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
    /// `y = 0.9 y + x`, which reports idle and clears `y` in the first silent block, long before
    /// the ring is over: both runs of the idle check clear at the same call.
    ReportsBeforeTheRingOut,
    /// `y = 0.9 y + x`, which reports idle and clears `y` once `y` is under 1e-9.
    ReportsAfterTheRingOut,
    /// `y = (x + 2 x1 + x2) / 4` over the last three inputs: symmetric about one frame of delay,
    /// which it declares.
    SymmetricDeclared,
    /// The same filter, declaring no latency.
    SymmetricUndeclared,
    /// `y = (x + x1) / 2`: centred half a frame late, which it declares as one frame.
    MeanOfTwoDeclaredAsOne,
    /// The same filter, declaring two frames.
    MeanOfTwoDeclaredAsTwo,
    /// `y = x` plus the value of the cell the test writes, read at every frame of the call.
    AddsACell,
    /// `y = x` plus a little that grows with the frames the node has been called for, so the
    /// output depends on when the node was added.
    CountsItsOwnFrames,
    /// `y = g x` with `g` the cell the test writes, and it reports idle while its input is silent.
    ScalesByACellAndSkips,
    /// The same, but the first call after a report keeps the `g` of the call that reported.
    DropsAWriteMadeWhileSkipped,
    /// `y = g x` as `ScalesByACellAndSkips`, and it wakes for a `g` it has not read.
    ScalesByACellAndWakes,
    /// The same, but the call it wakes for keeps the `g` it had.
    WakesAndTakesTheWriteLate,
    /// The same, but once woken it says it wakes in every block from then on.
    KeepsWaking,
}

pub(crate) struct Probe {
    pub(crate) fault: Fault,
    /// The bits of an `f64` the test writes between calls.
    pub(crate) cell: Arc<AtomicU64>,
}

struct ProbeProcessor<F> {
    fault: Fault,
    cell: Arc<AtomicU64>,
    signal: AudioInput,
    control: AudioInput,
    out: AudioOutput,
    state: F,
    previous: F,
    older: F,
    /// The gain of the last call, and whether that call reported idle.
    gain: F,
    reported: bool,
    /// The bits of the cell last read, and whether it has ever woken.
    read: u64,
    woken: bool,
}

impl<F: Float> Node<F> for Probe {
    fn prepare(
        &mut self,
        _config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let frames = match self.fault {
            Fault::DeclaresWithoutDelaying => 5,
            Fault::SymmetricDeclared | Fault::MeanOfTwoDeclaredAsOne => 1,
            Fault::MeanOfTwoDeclaredAsTwo => 2,
            _ => 0,
        };
        let latency = Latency::new(Samples::new(frames)).expect("a latency");
        let mut ports = Declaration::new();
        ports.set_latency(latency);
        let signal = ports.audio_input(ChannelMap::MONO);
        let control = ports.audio_input(ChannelMap::MONO);
        let out = ports.audio_output(ChannelMap::MONO);
        let processor = ProbeProcessor {
            fault: self.fault,
            cell: self.cell.clone(),
            signal,
            control,
            out,
            state: F::ZERO,
            previous: F::ZERO,
            older: F::ZERO,
            gain: F::ZERO,
            reported: false,
            read: self.cell.load(Ordering::Relaxed),
            woken: false,
        };
        Ok((ports, Box::new(processor)))
    }
}

impl<F: Float> Processor<F> for ProbeProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let written = F::from_design(f64::from_bits(self.cell.load(Ordering::Relaxed)));
        let resumed = std::mem::take(&mut self.reported);
        let late = resumed && self.fault == Fault::WakesAndTakesTheWriteLate;
        if !(resumed && self.fault == Fault::DropsAWriteMadeWhileSkipped) && !late {
            self.gain = written;
        }
        self.read = self.cell.load(Ordering::Relaxed);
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
                    Fault::ReportsBeforeTheRingOut | Fault::ReportsAfterTheRingOut => {
                        self.state = F::lit(0.9) * self.state + input;
                        self.state
                    }
                    Fault::SymmetricDeclared | Fault::SymmetricUndeclared => {
                        let out = (input + F::lit(2.0) * self.previous + self.older) * F::lit(0.25);
                        self.older = self.previous;
                        self.previous = input;
                        out
                    }
                    Fault::MeanOfTwoDeclaredAsOne | Fault::MeanOfTwoDeclaredAsTwo => {
                        let out = (input + self.previous) * F::lit(0.5);
                        self.previous = input;
                        out
                    }
                    Fault::AddsACell => {
                        input + F::from_design(f64::from_bits(self.cell.load(Ordering::Relaxed)))
                    }
                    Fault::ScalesByACellAndSkips
                    | Fault::DropsAWriteMadeWhileSkipped
                    | Fault::ScalesByACellAndWakes
                    | Fault::WakesAndTakesTheWriteLate
                    | Fault::KeepsWaking => self.gain * input,
                    Fault::KeepsItsSumWhileIdle => {
                        self.state += input;
                        self.state
                    }
                    Fault::ReadsTheSilenceFlag if !control_silent => input + F::lit(1e-3),
                    Fault::AddsTheControl => input + control.plane(0)[i],
                    Fault::DependsOnTheCut => input + F::from_design(1e-3 * i as f64),
                    Fault::CoarseAtF32 if size_of::<F>() == 4 => input + F::lit(1e-3),
                    Fault::CountsItsOwnFrames => {
                        self.state += F::ONE;
                        input + F::lit(1e-6) * self.state
                    }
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
        if matches!(
            self.fault,
            Fault::ScalesByACellAndSkips
                | Fault::DropsAWriteMadeWhileSkipped
                | Fault::ScalesByACellAndWakes
                | Fault::WakesAndTakesTheWriteLate
                | Fault::KeepsWaking
        ) && signal_silent
        {
            self.reported = true;
            io.report_idle();
        }
        let rung_out = Into::<f64>::into(self.state).abs() < 1e-9;
        let reports = match self.fault {
            Fault::ReportsBeforeTheRingOut => true,
            Fault::ReportsAfterTheRingOut => rung_out,
            _ => false,
        };
        if reports && signal_silent {
            self.state = F::ZERO;
            io.report_idle();
        }
    }

    fn wakes(&mut self) -> bool {
        let written = self.cell.load(Ordering::Relaxed) != self.read;
        match self.fault {
            Fault::ScalesByACellAndWakes | Fault::WakesAndTakesTheWriteLate => written,
            Fault::KeepsWaking => {
                self.woken |= written;
                self.woken
            }
            _ => false,
        }
    }
}

/// A fresh instance of a probe with `fault`.
pub(crate) fn instance<F: Float>(fault: Fault) -> Instance<F> {
    Instance::new(Probe {
        fault,
        cell: Arc::default(),
    })
}

/// A probe of `fault` whose cell starts at 1, and the write of 0.5 to it.
pub(crate) fn scaled(fault: Fault) -> (Instance<f64>, impl FnOnce() + 'static) {
    let (instance, cell) = instance_with_cell(fault);
    cell.store(1.0f64.to_bits(), Ordering::Relaxed);
    let write = move || cell.store(0.5f64.to_bits(), Ordering::Relaxed);
    (instance, write)
}

/// A fresh instance of a probe with `fault` and the cell it reads.
pub(crate) fn instance_with_cell<F: Float>(fault: Fault) -> (Instance<F>, Arc<AtomicU64>) {
    let cell = Arc::new(AtomicU64::new(0.0f64.to_bits()));
    let probe = Probe {
        fault,
        cell: cell.clone(),
    };
    (Instance::new(probe), cell)
}
