//! A driver that calls a processor through `PortViews` and `Io`, as the renderer does, with the
//! two things `NodeRig` leaves out: an input flagged silent, and a node skipped while it is idle.

use crate::script::{Instance, Shape, Step, Wiring, fill};
use tutti_buffers::{Float, PlanesBuf};
use tutti_graph_node::{Alignment, Arrival, Io, OutputFrame, PortViews, Processor, RenderConfig};
use tutti_units::{Frame, Samples};

/// What a driven script produced: the bits of every output sample, block by block, and how many
/// blocks the driver skipped.
pub(crate) struct Driven {
    pub(crate) bits: Vec<Vec<u64>>,
    pub(crate) skipped: usize,
    /// How many outputs of how many calls the node marked silent.
    pub(crate) silenced: usize,
    /// The calls after which the node had reported idle.
    pub(crate) reported: usize,
}

/// How the driver treats the flags and the idle report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// An input is flagged silent when every sample reads exactly zero; a node that reported idle
    /// is skipped while every input is silent.
    Honour,
    /// The same flags, and every block is called.
    Ignore,
    /// No input is flagged silent, and every block is called: the rig's way.
    Unflagged,
}

/// Calls the node of `instance` through every step of `script` and records its outputs.
pub(crate) fn drive<F: Float>(
    mut instance: Instance<F>,
    config: RenderConfig,
    shape: Shape,
    script: &[Step],
    mode: Mode,
) -> Driven {
    let (declaration, mut processor) = instance
        .node
        .prepare(&config)
        .expect("the node prepares for the config");
    let wiring = Wiring::of(&declaration, shape);
    let longest = config.max_block().samples();
    let mut inputs: Vec<PlanesBuf<F>> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| PlanesBuf::zero(map.channels(), longest))
        .collect();
    let mut outputs: Vec<PlanesBuf<F>> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| PlanesBuf::zero(map.channels(), longest))
        .collect();
    let mut driven = Driven {
        bits: Vec::new(),
        skipped: 0,
        silenced: 0,
        reported: 0,
    };
    let mut frame0 = 0u64;
    let mut idle = false;
    for (block, step) in script.iter().enumerate() {
        (instance.tweak)(block);
        let frames = step.frames;
        let mut silent = Vec::new();
        for (position, (_, is_control)) in wiring.inputs().enumerate() {
            let source = if is_control {
                step.controls[position - shape.signals]
            } else {
                step.signal
            };
            let mut planes = inputs[position].as_planes_mut();
            fill(&mut planes, source, position, frame0, frames);
            let planes = planes.as_planes().slice(..frames);
            silent.push(
                planes
                    .iter()
                    .all(|plane| plane.iter().all(|&x| x == F::ZERO)),
            );
        }
        let all_silent = silent.iter().all(|&flag| flag);
        if mode == Mode::Honour && idle && all_silent {
            driven.skipped += 1;
            let zeros = outputs
                .iter()
                .map(|buf| buf.channels().count() * frames)
                .sum();
            driven.bits.push(vec![0; zeros]);
            frame0 += frames as u64;
            continue;
        }
        let flags: Vec<bool> = match mode {
            Mode::Unflagged => vec![false; silent.len()],
            Mode::Honour | Mode::Ignore => silent,
        };
        for buf in &mut outputs {
            buf.as_planes_mut()
                .iter_mut()
                .for_each(|plane| plane.fill(F::from_design(f64::NAN)));
        }
        let marked = call(
            &mut *processor,
            &mut inputs,
            &mut outputs,
            &flags,
            frames,
            frame0,
        );
        idle = marked.idle;
        driven.reported += usize::from(marked.idle);
        driven.silenced += marked
            .outputs_silent
            .iter()
            .filter(|&&silent| silent)
            .count();
        let mut bits = Vec::new();
        for (buf, silenced) in outputs.iter().zip(marked.outputs_silent) {
            for plane in buf.as_planes().slice(..frames).iter() {
                bits.extend(plane.iter().map(|&x| {
                    if silenced {
                        0
                    } else {
                        Into::<f64>::into(x).to_bits()
                    }
                }));
            }
        }
        driven.bits.push(bits);
        frame0 += frames as u64;
    }
    driven
}

struct Marked {
    idle: bool,
    outputs_silent: Vec<bool>,
}

/// One call of `processor` over `frames` frames, under the denormal flush the renderer sets.
fn call<F: Float>(
    processor: &mut dyn Processor<F>,
    inputs: &mut [PlanesBuf<F>],
    outputs: &mut [PlanesBuf<F>],
    flags: &[bool],
    frames: usize,
    frame0: u64,
) -> Marked {
    let mut views = PortViews::new();
    for (buf, &flag) in inputs.iter().zip(flags) {
        views
            .push_audio_input(buf.as_planes(), flag)
            .expect("few ports");
    }
    for buf in outputs.iter_mut() {
        views
            .push_audio_output(buf.as_planes_mut())
            .expect("few ports");
    }
    let output_frame = OutputFrame::new(
        Frame::new(frame0),
        Alignment::new(Samples::ZERO),
        Arrival::new(Samples::ZERO),
    );
    {
        let mut io = Io::new(&mut views, Samples::new(frames), output_frame)
            .expect("the views hold the block");
        flush_denormals::with_no_denormals(|| processor.process(&mut io));
    }
    Marked {
        idle: views.idle_reported(),
        outputs_silent: views.audio_outputs_silent().collect(),
    }
}
