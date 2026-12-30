//! What the tests of the dynamics nodes share: the checks every node passes, and rendering a node
//! over a script.

use tutti_buffers::Float;
use tutti_graph_contract::{
    InputBlock, Instance, LatencyBy, Shape, Source, f32_agrees_with_f64, idle_is_honest,
    latency_is_as_declared, non_finite_input_does_not_latch, output_does_not_depend_on_the_cut,
    process_does_not_allocate, silent_control_equals_knob, writes_every_output_sample,
};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, Node, OutputFrame, RenderConfig};
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_contract::rendered_every_block;
pub(crate) use tutti_nodes_contract::{assert_near, bits};
use tutti_units::{Frame, Samples};

/// The frames of the blocks of the idle scripts.
pub(crate) const BLOCK: usize = 64;

/// Every check of the contract on the node `make` builds.
pub(crate) fn every_check<F: Float>(mut make: impl FnMut() -> Instance<F>, shape: Shape) {
    let config = RenderConfig::default();
    writes_every_output_sample(&mut make, shape, config).unwrap();
    non_finite_input_does_not_latch(&mut make, shape, config).unwrap();
    latency_is_as_declared(&mut make, shape, config, LatencyBy::Onset).unwrap();
    silent_control_equals_knob(&mut make, shape, config).unwrap();
    output_does_not_depend_on_the_cut(&mut make, shape, config).unwrap();
    process_does_not_allocate(&mut make, shape, config).unwrap();
}

/// The f32 and the f64 node play the same stream within `bound`.
pub(crate) fn assert_widths_agree(
    make32: impl FnMut() -> Instance<f32>,
    make64: impl FnMut() -> Instance<f64>,
    shape: Shape,
    bound: f64,
) {
    f32_agrees_with_f64(make32, make64, shape, RenderConfig::default(), None, bound).unwrap();
}

/// Noise of amplitude `level` on every signal input, `silent` blocks of silence on every input,
/// sound again, a burst on the control inputs over silent signals, silence, sound on both.
pub(crate) fn idle_script(signals: usize, silent: usize, level: f64) -> Vec<InputBlock> {
    let step = |signal, control| {
        let mut step = InputBlock::new(BLOCK, signal, control);
        for index in 0..signals {
            step = step.with_signal(index, signal);
        }
        step
    };
    let mut script = vec![step(Source::Noise(level), Source::Silence); 3];
    script.extend(vec![step(Source::Silence, Source::Silence); silent]);
    script.extend(vec![step(Source::Noise(level), Source::Silence); 3]);
    script.extend(vec![step(Source::Silence, Source::Silence); silent]);
    script.extend(vec![step(Source::Silence, Source::Noise(0.5)); 4]);
    script.extend(vec![step(Source::Silence, Source::Silence); silent]);
    script.extend(vec![step(Source::Noise(level), Source::Noise(0.5)); 3]);
    script
}

/// Noise of amplitude `level` on every signal input in `loud` blocks of `block` frames, `silent` blocks of silence on
/// every input, and so twice more, with no sound on a control input: a node that is skipped through
/// the silence resumes where a node that runs it is, which a control moving at the resume would
/// not leave (a ramp that a skip jumps over).
pub(crate) fn sound_between_silences(
    block: usize,
    signals: usize,
    loud: usize,
    silent: usize,
    level: f64,
) -> Vec<InputBlock> {
    let step = |signal| {
        let mut step = InputBlock::new(block, signal, Source::Silence);
        for index in 0..signals {
            step = step.with_signal(index, signal);
        }
        step
    };
    let mut script = Vec::new();
    for _ in 0..3 {
        script.extend(vec![step(Source::Noise(level)); loud]);
        script.extend(vec![step(Source::Silence); silent]);
    }
    script.extend(vec![step(Source::Noise(level)); loud]);
    script
}

/// `blocks` blocks of `step`.
pub(crate) fn blocks(blocks: usize, step: InputBlock) -> Vec<InputBlock> {
    vec![step; blocks]
}

/// The skipped and the reporting calls of `node` over `script`, called as the renderer does.
pub(crate) fn idle_of<F: Float>(
    node: impl Node<F> + 'static,
    shape: Shape,
    script: &[InputBlock],
) -> (usize, usize) {
    let seen = render_honouring_idle(Instance::new(node), shape, RenderConfig::default(), script);
    (seen.skipped, seen.reported)
}

/// The blocks the honest-idle check skipped on `make` over `script`.
pub(crate) fn honest_idle_skips<F: Float>(
    make: impl FnMut() -> Instance<F>,
    shape: Shape,
    script: &[InputBlock],
) -> usize {
    idle_is_honest(make, shape, RenderConfig::default(), script)
        .unwrap()
        .skipped
}

/// The level of a constant `x`, in dB.
pub(crate) fn to_decibels(x: f64) -> f64 {
    20.0 * x.log10()
}

/// The amplitude of `level` dB.
pub(crate) fn amplitude(level: f64) -> f64 {
    10f64.powf(level / 20.0)
}

/// The output of `node` over `script` as one sequence of samples, every block called.
pub(crate) fn played<F: Float>(
    node: impl Node<F> + 'static,
    shape: Shape,
    script: &[InputBlock],
) -> Vec<f64> {
    tutti_nodes_contract::played(Instance::new(node), shape, script)
}

/// The output of `node` over `script` as the renderer calls it: an input of exact zeros is marked
/// silent, as an unwired control input is.
pub(crate) fn played_unwired<F: Float>(
    node: impl Node<F> + 'static,
    shape: Shape,
    script: &[InputBlock],
) -> Vec<f64> {
    tutti_nodes_contract::played_unwired(Instance::new(node), shape, script)
}

/// The blocks skipped by `make`'s node over `script` as the renderer calls it, and the output of
/// every sample agreeing, bit for bit, with the node called through every block (with no input
/// marked silent, so that it never reports and runs every silence). The contract's `idle_is_honest`
/// compares a skipped node with one that reports and is called anyway, which clears in each call;
/// this one compares it with a node that never reports, so a clear that is not the rest of the
/// silence is caught.
pub(crate) fn skipping_equals_running<F: Float>(
    make: impl FnMut() -> Instance<F>,
    shape: Shape,
    script: &[InputBlock],
) -> usize {
    let (honoured, ran, skipped) = skipped_and_running(make, shape, script);
    for (at, (a, b)) in honoured.iter().zip(&ran).enumerate() {
        assert!(
            a.to_bits() == b.to_bits(),
            "sample {at}: skipping gives {a:e} where running gives {b:e}",
        );
    }
    skipped
}

/// The two outputs [`skipping_equals_running`] compares, skipped as the renderer skips and then
/// called through every block, and the blocks skipped; for a node whose state is not exactly at
/// rest when it is cleared, whose test compares them within a bound.
pub(crate) fn skipped_and_running<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    script: &[InputBlock],
) -> (Vec<f64>, Vec<f64>, usize) {
    let skipped = render_honouring_idle(make(), shape, RenderConfig::default(), script);
    let ran = tutti_nodes_contract::played(make(), shape, script);
    let honoured: Vec<f64> = skipped.blocks.into_iter().flatten().collect();
    assert_eq!(honoured.len(), ran.len());
    (honoured, ran, skipped.skipped)
}

/// `script` with `source` on control input `control` in every block.
pub(crate) fn with_input(script: &[InputBlock], control: usize, source: Source) -> Vec<InputBlock> {
    script
        .iter()
        .map(|step| step.with_control(control, source))
        .collect()
}

/// The first frame of `make`'s node whose bits differ between `script` with control input
/// `control` silent and with `source` on it. Mono nodes only: a sample is a frame.
pub(crate) fn first_frame_acted_on<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    script: &[InputBlock],
    control: usize,
    source: Source,
) -> Option<usize> {
    let script = in_blocks(script);
    let plain = bits(&tutti_nodes_contract::played(make(), shape, &script));
    let driven = with_input(&script, control, source);
    let driven = bits(&tutti_nodes_contract::played(make(), shape, &driven));
    plain.iter().zip(&driven).position(|(a, b)| a != b)
}

/// A constant `offset` on control input `control` of `plain`'s node gives the last sample of
/// `moved`'s, the same node with that control's cell at the moved value, so the offset is added
/// once; and it is not the last sample of `plain`'s node with nothing on the input.
pub(crate) fn input_is_the_moved_cell(
    mut plain: impl FnMut() -> Instance<f64>,
    moved: Instance<f64>,
    shape: Shape,
    script: &[InputBlock],
    (control, offset): (usize, f64),
) {
    let script = &in_blocks(script)[..];
    let last = |instance, script: &[InputBlock]| {
        *tutti_nodes_contract::played(instance, shape, script)
            .last()
            .unwrap()
    };
    let driven = last(
        plain(),
        &with_input(script, control, Source::Constant(offset)),
    );
    let moved = last(moved, script);
    assert_near(
        driven,
        moved,
        1e-9 * moved.abs(),
        &format!("input {control}"),
    );
    let undriven = last(plain(), script);
    assert!(
        (driven - undriven).abs() > 1e-6 * undriven.abs(),
        "input {control} moves nothing: {driven} and {undriven}"
    );
}

/// Zeros, NaN and the infinities on every control input give the bits of the cells alone.
pub(crate) fn zero_and_nan_inputs_move_nothing<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    signal: Source,
) {
    let mut play = |source| {
        let step = InputBlock::new(512, signal, source);
        bits(&tutti_nodes_contract::played(
            make(),
            shape,
            &blocks(16, step),
        ))
    };
    let want = play(Source::Silence);
    for source in [
        Source::Constant(0.0),
        Source::Constant(f64::NAN),
        Source::Constant(f64::INFINITY),
        Source::Constant(f64::NEG_INFINITY),
    ] {
        assert_eq!(play(source), want, "{source:?}");
    }
}

/// Noise on the signals and on every control input gives the same bits in blocks of 1, 17, 64 and
/// 512 frames.
pub(crate) fn driven_is_the_same_at_every_cut<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
) {
    // 17 times 512 frames.
    const FRAMES: usize = 8_704;
    let mut play = |block| {
        let mut step = InputBlock::new(block, Source::Noise(0.5), Source::Noise(0.3));
        for index in 0..shape.signals {
            step = step.with_signal(index, Source::Noise(0.5));
        }
        bits(&tutti_nodes_contract::played(
            make(),
            shape,
            &blocks(FRAMES / block, step),
        ))
    };
    let whole = play(512);
    for block in [1, 17, 64] {
        assert_eq!(play(block), whole, "blocks of {block} frames");
    }
}

/// `script` with no block longer than 512 frames, the longest the default configuration takes.
pub(crate) fn in_blocks(script: &[InputBlock]) -> Vec<InputBlock> {
    let mut cut = Vec::new();
    for &step in script {
        let mut left = step.frames;
        while left > 0 {
            let frames = left.min(512);
            let mut block = step;
            block.frames = frames;
            cut.push(block);
            left -= frames;
        }
    }
    cut
}

/// Calls with noise on every control input, then `silent` blocks of silence on every input, twice,
/// then driven sound again.
pub(crate) fn driven_between_silences(shape: Shape, silent: usize) -> Vec<InputBlock> {
    driven_between_silences_in(BLOCK, shape, silent)
}

/// [`driven_between_silences`] in blocks of `block` frames, with the same frames of sound and of
/// silence, each rounded up to whole blocks.
pub(crate) fn driven_between_silences_in(
    block: usize,
    shape: Shape,
    silent: usize,
) -> Vec<InputBlock> {
    let step = |signal, control| {
        let mut step = InputBlock::new(block, signal, control);
        for index in 0..shape.signals {
            step = step.with_signal(index, signal);
        }
        step
    };
    let loud = blocks(
        (8 * BLOCK).div_ceil(block),
        step(Source::Noise(0.5), Source::Noise(0.3)),
    );
    let quiet = blocks(
        (silent * BLOCK).div_ceil(block),
        step(Source::Silence, Source::Silence),
    );
    [&loud[..], &quiet, &loud, &quiet, &loud].concat()
}

/// The node `make` gives, with its write made in the block whose call first reports with nothing
/// written, and sound back three blocks later, inside the ramp the write starts: skipped as the
/// renderer skips it, it gives the bits of the same node with no input marked silent, which never
/// reports. A clear that took the ramp to its aim at once is heard against it.
pub(crate) fn a_write_as_the_tail_runs_out_is_ramped<W: FnOnce() + 'static>(
    make: impl FnMut() -> (Instance<f64>, W),
    shape: Shape,
) {
    let (skipped, called) = written_as_the_tail_runs_out(make, shape);
    assert_eq!(bits(&skipped), bits(&called));
}

/// The output of the node skipped, and of the node never skipped, over the script of
/// [`a_write_as_the_tail_runs_out_is_ramped`], whose assertion a node with a state that is not
/// exactly at rest when it is cleared makes within a bound.
pub(crate) fn written_as_the_tail_runs_out<W: FnOnce() + 'static>(
    mut make: impl FnMut() -> (Instance<f64>, W),
    shape: Shape,
) -> (Vec<f64>, Vec<f64>) {
    let config = RenderConfig::default();
    let sound = InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence);
    let quiet = InputBlock::new(BLOCK, Source::Silence, Source::Silence);
    let (loud, silent) = (8, 2_000);
    let mut script = vec![sound; loud];
    script.extend(blocks(silent, quiet));
    let rendered = render_honouring_idle(make().0, shape, config, &script);
    let reports = loud + silent - rendered.skipped - 1;

    let mut script = vec![sound; loud];
    script.extend(blocks(reports - loud + 3, quiet));
    script.extend(vec![sound; 8]);
    // Silence enough for the node to report after all of it.
    script.extend(blocks(silent, quiet));
    let mut written = || {
        let (node, write) = make();
        node.with_tweak_at((reports * BLOCK) as u64, write)
    };
    let called = rendered_every_block(written(), shape, config, &script);
    let skipped = render_honouring_idle(written(), shape, config, &script);
    assert!(skipped.reported > 0, "the node never reports");
    (skipped.blocks.concat(), called.concat())
}

/// The block of `signal` that a node with `PORTS` audio inputs, the signal first, makes at frame
/// `at`, after silence from frame `first`. With `first` at `at`, the block is the node's first.
pub(crate) fn block_after_silence<const PORTS: usize>(
    node: &mut impl Node<f32>,
    mut first: u64,
    at: u64,
    signal: &[f32],
) -> Vec<f32> {
    let mut rig = NodeRig::prepare(node, RenderConfig::default()).unwrap();
    let input = rig.declaration().audio_inputs().indices::<PORTS>().unwrap()[0];
    let [output] = rig.declaration().audio_outputs().indices().unwrap();
    let frames = Samples::new(signal.len());
    let mut run = |signal: &[f32], first: u64| {
        rig.audio_input_mut(input).plane_mut(0)[..signal.len()].copy_from_slice(signal);
        let start = OutputFrame::new(Frame::new(first), Alignment::ZERO, Arrival::ZERO);
        rig.run(frames, start).unwrap();
        rig.audio_output(output).plane(0)[..signal.len()].to_vec()
    };
    let silence = vec![0.0; signal.len()];
    while first < at {
        run(&silence, first);
        first += signal.len() as u64;
    }
    run(signal, at)
}

/// Every sample of `added`, a node added late, is that of `silent`, one that heard the silence.
pub(crate) fn assert_alike(added: &[f32], silent: &[f32]) {
    for (frame, (a, b)) in added.iter().zip(silent).enumerate() {
        assert!(
            (a - b).abs() < 1e-5,
            "frame {frame}: added {a}, heard silence {b}"
        );
    }
}
