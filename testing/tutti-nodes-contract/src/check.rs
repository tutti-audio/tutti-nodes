//! The checks.

use crate::drive::{Mode, drive};
use crate::script::{Instance, Shape, Source, Step, Wiring, fill, standard_script};
use assert_no_alloc::assert_no_alloc;
use tutti_buffers::Float;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
use tutti_units::{Frame, Samples};

/// How a call of the rig is made.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Gate {
    /// Under the denormal flush the renderer sets.
    Plain,
    /// The same, inside `assert_no_alloc`.
    NoAlloc,
}

/// The rig over the node of `instance`, and the script run through it; `after` sees the rig after
/// each block, with the index of the block and its first frame.
fn through_rig<F: Float>(
    mut instance: Instance<F>,
    config: RenderConfig,
    shape: Shape,
    script: &[Step],
    gate: Gate,
    mut after: impl FnMut(usize, u64, &NodeRig<F>, &Wiring),
) {
    let mut rig = NodeRig::<F>::prepare(&mut instance.node, config)
        .expect("the node prepares for the config");
    let wiring = Wiring::of(rig.declaration(), shape);
    let mut frame0 = 0u64;
    for (block, step) in script.iter().enumerate() {
        (instance.tweak)(block);
        for (position, (port, is_control)) in wiring.inputs().enumerate() {
            let source = if is_control {
                step.controls[position - shape.signals]
            } else {
                step.signal
            };
            fill(
                &mut rig.audio_input_mut(port),
                source,
                position,
                frame0,
                step.frames,
            );
        }
        let frames = Samples::new(step.frames);
        let output = OutputFrame::new(
            Frame::new(frame0),
            Alignment::new(Samples::ZERO),
            Arrival::new(Samples::ZERO),
        );
        let ran = match gate {
            Gate::Plain => flush_denormals::with_no_denormals(|| rig.run(frames, output)),
            Gate::NoAlloc => {
                flush_denormals::with_no_denormals(|| assert_no_alloc(|| rig.run(frames, output)))
            }
        };
        ran.unwrap_or_else(|error| panic!("block {block}: the rig refused the call: {error}"));
        if let Some(message) = rig.panic_message() {
            panic!("block {block}: the node panicked: {message}");
        }
        after(block, frame0, &rig, &wiring);
        frame0 += step.frames as u64;
    }
}

/// The bits of every output sample of the last block of `rig`.
fn output_bits<F: Float>(rig: &NodeRig<F>, wiring: &Wiring) -> Vec<u64> {
    let mut bits = Vec::new();
    for &port in &wiring.outputs {
        for plane in rig.audio_output(port).iter() {
            bits.extend(plane.iter().map(|&x| Into::<f64>::into(x).to_bits()));
        }
    }
    bits
}

fn max_block(config: RenderConfig) -> usize {
    config.max_block().get()
}

/// Every sample of every output is written, on every call (R79).
///
/// The rig fills every output with NaN before a call, so with finite inputs a sample the node did
/// not write is not finite. The script has blocks of every length from one frame to the largest,
/// with noise on the signals, once with the control inputs silent and once with noise on them.
///
/// # Panics
///
/// When an output sample is not finite after a call, or the node panics.
pub fn writes_every_output_sample<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) {
    for control in [Source::Silence, Source::Noise(0.25)] {
        let script = standard_script(max_block(config), control);
        through_rig(
            make(),
            config,
            shape,
            &script,
            Gate::Plain,
            |block, _, rig, _| {
                assert!(
                    rig.outputs_finite(),
                    "block {block} ({} frames, control {control:?}): an output sample was left unwritten or is not finite",
                    script[block].frames,
                );
            },
        );
    }
}

/// A NaN or an infinity in the input is passed on and nothing of it is kept (R43).
///
/// A block of NaN, then one of infinity, is fed to every signal input; then the same to every
/// control input; each is followed by silence on the signals and silence on the controls. Every
/// output block that starts at least the node's latency and one block after the bad block must be
/// finite.
///
/// # Panics
///
/// When such a block holds a sample that is not finite, or the node panics.
pub fn non_finite_input_does_not_latch<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) {
    let block = max_block(config).min(64);
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for on_controls in [false, true] {
            if on_controls && shape.controls == 0 || !on_controls && shape.signals == 0 {
                continue;
            }
            let (loud, quiet) = if on_controls {
                (
                    Step::new(block, Source::Noise(0.5), Source::Constant(bad)),
                    Step::new(block, Source::Noise(0.5), Source::Silence),
                )
            } else {
                (
                    Step::new(block, Source::Constant(bad), Source::Silence),
                    Step::new(block, Source::Silence, Source::Silence),
                )
            };
            let latency = latency_of(&mut make, config);
            let instance = make();
            let mut script = vec![Step::new(block, Source::Noise(0.5), Source::Silence), loud];
            let clear_from = script.len();
            let blocks_for_latency = latency.div_ceil(block) + 2;
            script.extend(std::iter::repeat_n(quiet, blocks_for_latency + 2));
            through_rig(
                instance,
                config,
                shape,
                &script,
                Gate::Plain,
                |index, frame0, rig, _| {
                    let first_clear = (clear_from * block) as u64 + latency as u64 + block as u64;
                    if frame0 >= first_clear {
                        assert!(
                            rig.outputs_finite(),
                            "block {index}: a {bad} on the {} inputs is still in the output, {} frames after it",
                            if on_controls { "control" } else { "signal" },
                            frame0 - (clear_from * block) as u64,
                        );
                    }
                },
            );
        }
    }
}

/// The latency, in frames, the node of a fresh instance declares.
fn latency_of<F: Float>(make: &mut impl FnMut() -> Instance<F>, config: RenderConfig) -> usize {
    let mut instance = make();
    NodeRig::<F>::prepare(&mut instance.node, config)
        .expect("the node prepares")
        .declaration()
        .latency()
        .get()
        .get()
}

/// An impulse at frame `F` of the first signal input appears first at frame `F` plus the declared
/// latency.
///
/// The precondition is that the node's response to an impulse is not exactly zero at its first
/// frame: a node with an attack or a delay of its own fails it. A single frame of 1.0 is fed at
/// frame 37, in blocks of at most 64 frames; every output sample before the first nonzero one
/// must be exactly zero and the first nonzero one must be at 37 plus the latency.
///
/// # Panics
///
/// When the first response is at another frame, when there is none, or when the node has no
/// signal input.
pub fn impulse_arrives_at_latency<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) {
    assert!(
        shape.signals > 0,
        "the node has no signal input to feed an impulse to"
    );
    const AT: u64 = 37;
    let latency = latency_of(&mut make, config) as u64;
    let block = max_block(config).min(64);
    let blocks = ((AT + latency) as usize).div_ceil(block) + 3;
    let script: Vec<Step> = (0..blocks)
        .map(|_| Step::new(block, Source::Impulse(AT), Source::Silence))
        .collect();
    let mut first: Option<u64> = None;
    through_rig(
        make(),
        config,
        shape,
        &script,
        Gate::Plain,
        |_, frame0, rig, wiring| {
            if first.is_some() {
                return;
            }
            first = wiring
                .outputs
                .iter()
                .flat_map(|&port| {
                    rig.audio_output(port)
                        .iter()
                        .filter_map(|plane| plane.iter().position(|&x| Into::<f64>::into(x) != 0.0))
                        .collect::<Vec<_>>()
                })
                .min()
                .map(|i| frame0 + i as u64);
        },
    );
    let first =
        first.unwrap_or_else(|| panic!("the impulse at frame {AT} never reached an output"));
    assert_eq!(
        first,
        AT + latency,
        "the first response is at frame {first}, the impulse at {AT} and the declared latency {latency}",
    );
}

/// What [`idle_is_honest`] saw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdleSummary {
    /// The blocks of the script.
    pub blocks: usize,
    /// The blocks the honouring driver skipped because the node had reported idle.
    pub skipped: usize,
}

/// Honouring the node's idle reports and dropping them give the same output bits.
///
/// One driver calls every block of `script`; the other skips a block when the node reported idle
/// on its last call and every input is silent in this block, and writes exact zeros for it, as the
/// renderer does. An input is flagged silent when every sample is exactly zero. The outputs of
/// the two must agree bit for bit in every block.
///
/// The summary says how many blocks the honouring driver skipped, so a test of a node that is
/// meant to report idle asserts it did.
///
/// # Panics
///
/// When an output bit differs.
#[must_use]
pub fn idle_is_honest<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
    script: &[Step],
) -> IdleSummary {
    let honoured = drive(make(), config, shape, script, Mode::Honour);
    let ignored = drive(make(), config, shape, script, Mode::Ignore);
    for (block, (a, b)) in honoured.bits.iter().zip(&ignored.bits).enumerate() {
        if let Some(at) = a.iter().zip(b).position(|(x, y)| x != y) {
            panic!(
                "block {block}, output sample {at}: honouring the idle reports gives {:e} where dropping them gives {:e}",
                f64::from_bits(a[at]),
                f64::from_bits(b[at]),
            );
        }
    }
    IdleSummary {
        blocks: script.len(),
        skipped: honoured.skipped,
    }
}

/// A control input that reads silence moves nothing: the node's output with its control inputs
/// flagged silent is the output with the same zeros not flagged, bit for bit.
///
/// The signals are noise in blocks of every length; `make`'s `tweak` may move the cells during the
/// script.
///
/// # Panics
///
/// When an output bit differs, or the node has no control input.
pub fn silent_control_equals_cell<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) {
    assert!(shape.controls > 0, "the node has no control input");
    let script = standard_script(max_block(config), Source::Silence);
    let flagged = drive(make(), config, shape, &script, Mode::Ignore);
    let unflagged = drive(make(), config, shape, &script, Mode::Unflagged);
    for (block, (a, b)) in flagged.bits.iter().zip(&unflagged.bits).enumerate() {
        if let Some(at) = a.iter().zip(b).position(|(x, y)| x != y) {
            panic!(
                "block {block}, output sample {at}: a silent control input gives {:e}, the same zeros not flagged silent give {:e}",
                f64::from_bits(a[at]),
                f64::from_bits(b[at]),
            );
        }
    }
}

/// `process` allocates and frees nothing.
///
/// The script of [`writes_every_output_sample`] is called inside `assert_no_alloc`, which aborts
/// the process on an allocation or a free. It checks nothing unless the test binary installs
/// `assert_no_alloc::AllocDisabler` as its global allocator:
///
/// ```no_run
/// #[global_allocator]
/// static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;
/// ```
///
/// # Panics
///
/// When the node panics.
pub fn process_does_not_allocate<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) {
    for control in [Source::Silence, Source::Noise(0.25)] {
        let script = standard_script(max_block(config), control);
        through_rig(
            make(),
            config,
            shape,
            &script,
            Gate::NoAlloc,
            |_, _, _, _| {},
        );
    }
}

/// The output bits of the standard script, block by block, for a test that compares two nodes.
///
/// # Panics
///
/// When the node panics.
#[must_use]
pub fn render<F: Float>(
    instance: Instance<F>,
    shape: Shape,
    config: RenderConfig,
    script: &[Step],
) -> Vec<Vec<f64>> {
    let mut blocks = Vec::new();
    through_rig(
        instance,
        config,
        shape,
        script,
        Gate::Plain,
        |_, _, rig, wiring| {
            blocks.push(
                output_bits(rig, wiring)
                    .into_iter()
                    .map(f64::from_bits)
                    .collect(),
            );
        },
    );
    blocks
}

/// What [`render_honouring_idle`] saw.
#[derive(Clone, Debug, PartialEq)]
pub struct Rendered {
    /// The output samples of every block (the planes of the outputs one after the other).
    pub blocks: Vec<Vec<f64>>,
    /// The blocks the driver skipped because the node had reported idle.
    pub skipped: usize,
    /// The outputs the node marked silent, summed over the calls.
    pub silenced: usize,
    /// The calls after which the node reported idle, whether the driver then skipped it or not.
    pub reported: usize,
}

/// The output of the node over `script` as the driver calls it, honouring the idle reports: an
/// input is flagged silent when every sample reads exactly zero, and a block is skipped, with
/// zeros as outputs, when the node reported idle on its last call and every input is silent. An
/// output the node marks silent reads as zeros.
///
/// # Panics
///
/// When the node panics.
#[must_use]
pub fn render_honouring_idle<F: Float>(
    instance: Instance<F>,
    shape: Shape,
    config: RenderConfig,
    script: &[Step],
) -> Rendered {
    let driven = drive(instance, config, shape, script, Mode::Honour);
    let blocks = driven
        .bits
        .iter()
        .map(|bits| bits.iter().map(|&bits| f64::from_bits(bits)).collect())
        .collect();
    Rendered {
        blocks,
        skipped: driven.skipped,
        silenced: driven.silenced,
        reported: driven.reported,
    }
}
