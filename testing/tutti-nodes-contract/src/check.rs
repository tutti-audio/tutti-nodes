//! The checks.

use crate::script::{Instance, Shape, Source, Step, Wiring, fill, standard_script};
use assert_no_alloc::assert_no_alloc;
use tutti_buffers::Float;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
use tutti_units::{Frame, Samples};

/// How the rig is driven for one pass over a script.
#[derive(Clone, Copy)]
struct Pass {
    /// Whether an input whose block is exact zeros is marked silent, as the renderer marks an
    /// unwired one.
    flag_silent: bool,
    /// Whether the rig skips the node as the renderer does once it has reported idle.
    honour_idle: bool,
    /// Whether a call is made inside `assert_no_alloc`.
    no_alloc: bool,
}

impl Pass {
    /// Every block is called and no input is marked.
    const UNFLAGGED: Self = Self {
        flag_silent: false,
        honour_idle: false,
        no_alloc: false,
    };
    /// Every block is called, an input of zeros is marked silent.
    const FLAGGED: Self = Self {
        flag_silent: true,
        ..Self::UNFLAGGED
    };
    /// Marked inputs, and the node is skipped while it is idle.
    const HONOURING: Self = Self {
        honour_idle: true,
        ..Self::FLAGGED
    };
}

/// Both ways of presenting an input of zeros: unmarked, and marked silent.
const BOTH: [Pass; 2] = [Pass::UNFLAGGED, Pass::FLAGGED];

/// The rig over the node of `instance`, and the script played through it; `after` sees the rig after
/// each block, with the index of the block and its first frame.
fn through_rig<F: Float>(
    mut instance: Instance<F>,
    config: RenderConfig,
    shape: Shape,
    script: &[Step],
    pass: Pass,
    mut after: impl FnMut(usize, u64, &NodeRig<F>, &Wiring),
) {
    let mut rig = NodeRig::<F>::prepare(&mut instance.node, config)
        .expect("the node prepares for the config");
    rig.honour_idle(pass.honour_idle);
    let wiring = Wiring::of(rig.declaration(), shape);
    let mut frame0 = 0u64;
    for (block, step) in script.iter().enumerate() {
        (instance.tweak)(block);
        for (position, (port, is_control)) in wiring.inputs().enumerate() {
            let source = if is_control {
                step.controls[position - shape.signals]
            } else {
                step.signals[position]
            };
            let mut planes = rig.audio_input_mut(port);
            fill(&mut planes, source, position, frame0, step.frames);
            let zeros = planes
                .as_planes()
                .slice(..step.frames)
                .iter()
                .all(|plane| plane.iter().all(|&x| x == F::ZERO));
            if pass.flag_silent && zeros {
                rig.silence_audio_input(port);
            }
        }
        let frames = Samples::new(step.frames);
        let output = OutputFrame::new(
            Frame::new(frame0),
            Alignment::new(Samples::ZERO),
            Arrival::new(Samples::ZERO),
        );
        let ran = flush_denormals::with_no_denormals(|| {
            if pass.no_alloc {
                assert_no_alloc(|| rig.run(frames, output))
            } else {
                rig.run(frames, output)
            }
        });
        ran.unwrap_or_else(|error| panic!("block {block}: the rig refused the call: {error}"));
        if let Some(message) = rig.panic_message() {
            panic!("block {block}: the node panicked: {message}");
        }
        after(block, frame0, &rig, &wiring);
        frame0 += step.frames as u64;
    }
}

/// The bits of every plane of every output of the last block of `rig`. A block the rig skipped,
/// or an output the node marked silent, reads as zeros.
fn plane_bits<F: Float>(rig: &NodeRig<F>, wiring: &Wiring) -> Vec<Vec<u64>> {
    wiring
        .outputs
        .iter()
        .flat_map(|&port| {
            rig.audio_output(port)
                .iter()
                .map(|plane| {
                    plane
                        .iter()
                        .map(|&x| Into::<f64>::into(x).to_bits())
                        .collect()
                })
                .collect::<Vec<Vec<u64>>>()
        })
        .collect()
}

/// The bits of every output sample of the last block of `rig`, the planes of the outputs one after
/// the other.
fn output_bits<F: Float>(rig: &NodeRig<F>, wiring: &Wiring) -> Vec<u64> {
    plane_bits(rig, wiring).concat()
}

/// The output of every block of `script` as `output_bits` reads it, and the blocks skipped.
fn bits_of<F: Float>(
    instance: Instance<F>,
    config: RenderConfig,
    shape: Shape,
    script: &[Step],
    pass: Pass,
) -> (Vec<Vec<u64>>, usize) {
    let (mut blocks, mut skipped) = (Vec::new(), 0);
    through_rig(
        instance,
        config,
        shape,
        script,
        pass,
        |_, _, rig, wiring| {
            skipped += usize::from(rig.skipped());
            blocks.push(output_bits(rig, wiring));
        },
    );
    (blocks, skipped)
}

/// Panics at the first block and sample where `a` and `b` differ, with `what` naming the pair.
fn assert_same_bits(a: &[Vec<u64>], b: &[Vec<u64>], what: impl Fn(f64, f64) -> String) {
    for (block, (a, b)) in a.iter().zip(b).enumerate() {
        if let Some(at) = a.iter().zip(b).position(|(x, y)| x != y) {
            panic!(
                "block {block}, output sample {at}: {}",
                what(f64::from_bits(a[at]), f64::from_bits(b[at])),
            );
        }
    }
}

fn max_block(config: RenderConfig) -> usize {
    config.max_block().get()
}

/// Every sample of every output is written, on every call (R79).
///
/// The rig fills every output with NaN before a call, so with finite inputs a sample the node did
/// not write is not finite. The script has blocks of every length from one frame to the largest,
/// with noise on the signals, with the control inputs silent (marked and not) and with noise on
/// them.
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
        for pass in BOTH {
            through_rig(make(), config, shape, &script, pass, |block, _, rig, _| {
                assert!(
                    rig.outputs_finite(),
                    "block {block} ({} frames, control {control:?}, marked {}): an output sample was left unwritten or is not finite",
                    script[block].frames,
                    pass.flag_silent,
                );
            });
        }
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
            let mut script = vec![Step::new(block, Source::Noise(0.5), Source::Silence), loud];
            let clear_from = script.len();
            let blocks_for_latency = latency.div_ceil(block) + 2;
            script.extend(std::iter::repeat_n(quiet, blocks_for_latency + 2));
            for pass in BOTH {
                through_rig(
                    make(),
                    config,
                    shape,
                    &script,
                    pass,
                    |index, frame0, rig, _| {
                        let first_clear =
                            (clear_from * block) as u64 + latency as u64 + block as u64;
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
    for pass in BOTH {
        let mut first: Option<u64> = None;
        through_rig(
            make(),
            config,
            shape,
            &script,
            pass,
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
                            .filter_map(|plane| {
                                plane.iter().position(|&x| Into::<f64>::into(x) != 0.0)
                            })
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
}

/// What [`idle_is_honest`] saw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdleSummary {
    /// The blocks of the script.
    pub blocks: usize,
    /// The blocks the rig skipped because the node had reported idle.
    pub skipped: usize,
}

/// Honouring the node's idle reports and dropping them give the same output bits.
///
/// The rig runs `script` twice with every input of exact zeros marked silent. With
/// [`honour_idle`](NodeRig::honour_idle) on it skips a block when the node reported idle on its
/// last call and every input is silent in this one, and the skipped outputs are zeros, as in the
/// renderer; with it off it calls every block. The outputs of the two must agree bit for bit in
/// every block.
///
/// The summary says how many blocks the honouring pass skipped, so a test of a node that is meant
/// to report idle asserts it did.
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
    let (honoured, skipped) = bits_of(make(), config, shape, script, Pass::HONOURING);
    let (ignored, _) = bits_of(make(), config, shape, script, Pass::FLAGGED);
    assert_same_bits(&honoured, &ignored, |a, b| {
        format!("honouring the idle reports gives {a:e} where dropping them gives {b:e}")
    });
    IdleSummary {
        blocks: script.len(),
        skipped,
    }
}

/// A control input that reads silence moves nothing: the node's output with its control inputs
/// marked silent is the output with the same zeros not marked, bit for bit.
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
    let (marked, _) = bits_of(make(), config, shape, &script, Pass::FLAGGED);
    let (unmarked, _) = bits_of(make(), config, shape, &script, Pass::UNFLAGGED);
    assert_same_bits(&marked, &unmarked, |a, b| {
        format!("a silent control input gives {a:e}, the same zeros not marked silent give {b:e}")
    });
}

/// The same stream gives the same output however it is cut into blocks.
///
/// The signals and control inputs are functions of the frame, so the script of every block length
/// from one frame to the largest block feeds the node the same samples. The output of each cut,
/// laid end to end, must equal the output of the longest cut bit for bit, with the control inputs
/// silent (marked and not) and with noise on them. The cells stay where the constructor put
/// them: `make`'s `tweak` is not called, because a cell written between blocks moves the stream at
/// a block, and where the blocks end is the cut.
///
/// # Panics
///
/// When an output bit differs, or the node panics.
pub fn output_does_not_depend_on_the_cut<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) {
    const FRAMES: usize = 600;
    let longest = max_block(config).min(FRAMES);
    let cuts = [1, 7, 16, 17, 64].map(|cut| cut.min(longest));
    for control in [Source::Silence, Source::Noise(0.25)] {
        for pass in BOTH {
            let mut stream = |cut: usize| {
                let mut script = vec![Step::new(cut, Source::Noise(0.5), control); FRAMES / cut];
                if !FRAMES.is_multiple_of(cut) {
                    script.push(Step::new(FRAMES % cut, Source::Noise(0.5), control));
                }
                let mut instance = make();
                instance.tweak = Box::new(|_| {});
                // The output samples of every plane, in frame order, planes one after the other.
                let mut planes: Vec<Vec<u64>> = Vec::new();
                through_rig(
                    instance,
                    config,
                    shape,
                    &script,
                    pass,
                    |_, _, rig, wiring| {
                        for (at, block) in plane_bits(rig, wiring).into_iter().enumerate() {
                            if planes.len() <= at {
                                planes.push(Vec::new());
                            }
                            planes[at].extend(block);
                        }
                    },
                );
                planes.concat()
            };
            let whole = stream(longest);
            for cut in cuts {
                let cut_stream = stream(cut);
                if let Some(at) = whole.iter().zip(&cut_stream).position(|(a, b)| a != b) {
                    panic!(
                        "control {control:?}, marked {}: cut into blocks of {cut} frames the output differs from blocks of {longest} at position {at}: {:e} against {:e}",
                        pass.flag_silent,
                        f64::from_bits(cut_stream[at]),
                        f64::from_bits(whole[at]),
                    );
                }
            }
        }
    }
}

/// The `f32` and the `f64` node play the same stream to within `bound`.
///
/// The script is the standard one with noise on the signals and the control inputs silent, so
/// every output sample of the narrow node must be within `bound` of the wide node's, in absolute
/// terms.
///
/// # Panics
///
/// When a sample differs by more than `bound`, or a node panics.
pub fn f32_agrees_with_f64(
    mut narrow: impl FnMut() -> Instance<f32>,
    mut wide: impl FnMut() -> Instance<f64>,
    shape: Shape,
    config: RenderConfig,
    bound: f64,
) {
    let script = standard_script(max_block(config), Source::Silence);
    let (narrow, _) = bits_of(narrow(), config, shape, &script, Pass::FLAGGED);
    let (wide, _) = bits_of(wide(), config, shape, &script, Pass::FLAGGED);
    for (block, (a, b)) in narrow.iter().zip(&wide).enumerate() {
        for (at, (&a, &b)) in a.iter().zip(b).enumerate() {
            let (a, b) = (f64::from_bits(a), f64::from_bits(b));
            assert!(
                (a - b).abs() <= bound,
                "block {block}, output sample {at}: f32 gives {a:e}, f64 gives {b:e}, further apart than {bound:e}",
            );
        }
    }
}

/// `process` allocates and frees nothing.
///
/// The script of [`writes_every_output_sample`] is called inside `assert_no_alloc`, which aborts
/// the process on an allocation or a free, with the control inputs silent (marked and not) and
/// with noise on them; then a script of sound, a long silence and sound again, with the idle
/// reports honoured, so the report, the skipped blocks and the first call after them are covered.
/// It checks nothing unless the test binary installs `assert_no_alloc::AllocDisabler` as its
/// global allocator:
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
    let guarded = |pass: Pass| Pass {
        no_alloc: true,
        ..pass
    };
    for control in [Source::Silence, Source::Noise(0.25)] {
        let script = standard_script(max_block(config), control);
        for pass in BOTH {
            through_rig(
                make(),
                config,
                shape,
                &script,
                guarded(pass),
                |_, _, _, _| {},
            );
        }
    }
    through_rig(
        make(),
        config,
        shape,
        &quiet_between_sound(max_block(config).min(64)),
        guarded(Pass::HONOURING),
        |_, _, _, _| {},
    );
}

/// Sound, a long silence (the control inputs silent too), sound again.
fn quiet_between_sound(block: usize) -> Vec<Step> {
    let step = |signal| Step::new(block, signal, Source::Silence);
    let mut script = vec![step(Source::Noise(0.5)); 3];
    script.extend(vec![step(Source::Silence); 120]);
    script.extend(vec![step(Source::Noise(0.5)); 3]);
    script
}

/// The output of `script`, block by block, with no input marked silent and every block called.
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
        Pass::UNFLAGGED,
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
    /// The blocks the rig skipped because the node had reported idle.
    pub skipped: usize,
    /// The outputs the node marked silent, summed over the calls it was called for.
    pub silenced: usize,
    /// The calls after which the node reported idle, whether the rig then skipped it or not.
    pub reported: usize,
}

/// The output of the node over `script` as the renderer calls it: an input whose samples are
/// exact zeros is marked silent, the node is skipped once it has reported idle while every input
/// is silent, and an output the node marks silent reads as zeros.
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
    let mut seen = Rendered {
        blocks: Vec::new(),
        skipped: 0,
        silenced: 0,
        reported: 0,
    };
    through_rig(
        instance,
        config,
        shape,
        script,
        Pass::HONOURING,
        |_, _, rig, wiring| {
            seen.blocks.push(
                output_bits(rig, wiring)
                    .into_iter()
                    .map(f64::from_bits)
                    .collect(),
            );
            if rig.skipped() {
                seen.skipped += 1;
            } else {
                seen.reported += usize::from(rig.idle_reported());
                seen.silenced += wiring
                    .outputs
                    .iter()
                    .filter(|&&port| rig.audio_output_is_silent(port))
                    .count();
            }
        },
    );
    seen
}
