//! What the tests of the node crates share: a script of equal blocks, a render read as one stream,
//! and the figures read off a stream (a sinusoid's amplitude and phase, a channel, a bound).

use std::f64::consts::TAU;
use std::ops::Range;
use tutti_buffers::{Block, ChannelCount, Float, Planes, PlanesMut};
use tutti_graph_contract::{Calls, InputBlock, Instance, Rendered, Shape, Source, render};
use tutti_graph_node::RenderConfig;

/// `blocks` blocks of `block` frames of `signal` on every signal input, the control inputs reading
/// `control`.
#[must_use]
pub fn script(blocks: usize, block: usize, signal: Source, control: Source) -> Vec<InputBlock> {
    vec![InputBlock::new(block, signal, control); blocks]
}

/// The output of `instance` over `script` with every block called, at the default configuration, as
/// one sequence of samples: the planes of the outputs one after the other in each block, the blocks
/// end to end.
///
/// # Panics
///
/// When the node panics.
#[must_use]
pub fn played<F: Float>(instance: Instance<F>, shape: Shape, script: &[InputBlock]) -> Vec<f64> {
    played_with_config(instance, shape, RenderConfig::default(), script)
}

/// [`played`] at `config`.
///
/// # Panics
///
/// When the node panics.
#[must_use]
pub fn played_with_config<F: Float>(
    instance: Instance<F>,
    shape: Shape,
    config: RenderConfig,
    script: &[InputBlock],
) -> Vec<f64> {
    rendered(instance, shape, config, script, Calls::EveryBlock)
        .blocks
        .into_iter()
        .flatten()
        .collect()
}

/// The output of `instance` over `script` as the renderer calls it (an input of exact zeros is
/// marked silent, an idle node is skipped, an output it marks silent reads as zeros), as one
/// sequence of samples like [`played`].
///
/// # Panics
///
/// When the node panics.
#[must_use]
pub fn played_unwired<F: Float>(
    instance: Instance<F>,
    shape: Shape,
    script: &[InputBlock],
) -> Vec<f64> {
    let config = RenderConfig::default();
    let Rendered { blocks, .. } = rendered(instance, shape, config, script, Calls::AsAGraph);
    blocks.into_iter().flatten().collect()
}

/// Panics unless `got` is within `bound` of `want`, with `what` naming the pair.
///
/// # Panics
///
/// When it is not.
pub fn assert_near(got: f64, want: f64, bound: f64, what: &str) {
    assert!(
        (got - want).abs() <= bound,
        "{what}: got {got}, want {want} within {bound}"
    );
}

/// Panics unless the two streams are within `bound` of each other from frame `from` on.
///
/// # Panics
///
/// When the lengths differ or a pair is further apart than `bound`.
pub fn assert_same_after(a: &[f64], b: &[f64], from: usize, bound: f64, what: &str) {
    assert_eq!(a.len(), b.len(), "{what}: the lengths differ");
    for (n, (x, y)) in a.iter().zip(b).enumerate().skip(from) {
        assert!((x - y).abs() <= bound, "{what}: frame {n}: {x} against {y}");
    }
}

/// The bits of `samples`, for an exact comparison.
#[must_use]
pub fn bits(samples: &[f64]) -> Vec<u64> {
    samples.iter().map(|x| x.to_bits()).collect()
}

/// Panics unless the two streams hold the same bits.
///
/// # Panics
///
/// When the lengths differ or a sample differs in a bit.
pub fn assert_same_bits(a: &[f64], b: &[f64], what: &str) {
    assert_eq!(a.len(), b.len(), "{what}: the lengths differ");
    let at = a
        .iter()
        .zip(b)
        .position(|(x, y)| x.to_bits() != y.to_bits());
    assert_eq!(at, None, "{what}: the streams differ");
}

/// Channel `channel` of an output of `channels` planes per block of `block` frames, as one stream:
/// the renderer's output lists the planes of each block one after the other.
#[must_use]
pub fn channel(out: &[f64], block: usize, channels: usize, channel: usize) -> Vec<f64> {
    out.chunks(block * channels)
        .flat_map(|chunk| {
            chunk[channel * block..(channel + 1) * block]
                .iter()
                .copied()
        })
        .collect()
}

/// The amplitude of the sinusoid of `cycles` per frame in the last `window` samples of `signal` (a
/// sine from frame 0 of the script), by correlation with a sine and a cosine of it. `window` holds
/// a whole number of its cycles, which makes the estimate exact for a sinusoid.
#[must_use]
pub fn amplitude(signal: &[f64], cycles: f64, window: usize) -> f64 {
    tone(signal, cycles, signal.len() - window, window).0
}

/// The sinusoid of `cycles` per frame in `window` samples of `signal` from frame `from`, by
/// correlation with a sine and a cosine of it: its amplitude and its phase in radians (the phase of
/// `a sin(2 pi cycles n + phase)` at frame `n` of the script).
///
/// With `window` a whole number of cycles of `cycles`, and of every other sinusoid in the signal,
/// the others correlate to zero.
#[must_use]
pub fn tone(signal: &[f64], cycles: f64, from: usize, window: usize) -> (f64, f64) {
    let (mut s, mut c) = (0.0, 0.0);
    for (n, y) in signal[from..from + window].iter().enumerate() {
        let phase = TAU * cycles * (from + n) as f64;
        s += y * phase.sin();
        c += y * phase.cos();
    }
    (2.0 * s.hypot(c) / window as f64, c.atan2(s))
}

/// The output of a dsp runner over `frames` frames of `signal` of `channels` channels, one call per
/// stretch of `stretches` (which tile `0..frames`): `each` gets the index of the stretch and its
/// block, where it retargets the runner and processes the block. One stream per channel.
///
/// # Panics
///
/// When the stretches do not fit `frames` or `channels` is not a valid width.
#[must_use]
pub fn through_runner(
    channels: ChannelCount,
    signal: Source,
    frames: usize,
    stretches: &[Range<usize>],
    mut each: impl FnMut(usize, &mut Block<'_, f64>),
) -> Vec<Vec<f64>> {
    let width = channels.count();
    let mut out = vec![vec![0.0; frames]; width];
    for (index, range) in stretches.iter().enumerate() {
        let len = range.len();
        let input: Vec<f64> = (0..width)
            .flat_map(|c| range.clone().map(move |n| signal.sample_at(0, c, n as u64)))
            .collect();
        let mut planes = vec![0.0; width * len];
        {
            let mut block = Block::new(
                Planes::new(&input, channels).unwrap(),
                PlanesMut::new(&mut planes, channels).unwrap(),
            )
            .unwrap();
            each(index, &mut block);
        }
        for (c, stream) in out.iter_mut().enumerate() {
            stream[range.clone()].copy_from_slice(&planes[c * len..(c + 1) * len]);
        }
    }
    out
}

/// The frames a runner takes to reach rest after an impulse at the first frame of every channel of
/// its input of `inputs` channels: `process` runs it over blocks of 16 frames into `outputs`
/// channels under flush-to-zero (as a renderer runs a node), the first with the impulse and the
/// rest silent, until `at_rest` says it is, and the count is the frames run. It is the dsp's own
/// figure for a node whose tail is `Tail::Unknown`.
///
/// # Panics
///
/// When `limit` frames are not enough.
pub fn frames_to_rest<F: Float, R>(
    runner: &mut R,
    inputs: ChannelCount,
    outputs: ChannelCount,
    mut process: impl FnMut(&mut R, &mut Block<'_, F>),
    at_rest: impl Fn(&R) -> bool,
    limit: usize,
) -> usize {
    const CHUNK: usize = 16;
    let mut input = vec![F::ZERO; inputs.count() * CHUNK];
    for plane in input.chunks_mut(CHUNK) {
        plane[0] = F::ONE;
    }
    let mut out = vec![F::ZERO; outputs.count() * CHUNK];
    flush_denormals::with_no_denormals(|| {
        let mut frames = 0;
        while frames < limit {
            {
                let mut block = Block::new(
                    Planes::new(&input, inputs).unwrap(),
                    PlanesMut::new(&mut out, outputs).unwrap(),
                )
                .unwrap();
                process(runner, &mut block);
            }
            input.fill(F::ZERO);
            frames += CHUNK;
            if at_rest(runner) {
                return frames;
            }
        }
        panic!("the runner is not at rest after {limit} frames");
    })
}

/// The blocks of a node, or the failure in its words.
pub(crate) fn rendered<F: Float>(
    instance: Instance<F>,
    shape: Shape,
    config: RenderConfig,
    script: &[InputBlock],
    calls: Calls,
) -> Rendered {
    render(instance, shape, config, script, calls).unwrap_or_else(|failure| panic!("{failure}"))
}

/// Blocks of uneven lengths of noise at 0.5, up to `max_block` frames, with `control` on the
/// control inputs.
#[must_use]
pub fn standard_script(max_block: usize, control: Source) -> Vec<InputBlock> {
    [
        max_block,
        1,
        17.min(max_block),
        (max_block / 2).max(1),
        64.min(max_block),
        3.min(max_block),
        max_block,
        max_block,
        7.min(max_block),
        max_block,
    ]
    .into_iter()
    .map(|frames| InputBlock::new(frames, Source::Noise(0.5), control))
    .collect()
}

/// The output of `instance` over `script`, block by block, with every block called.
///
/// # Panics
///
/// When the node panics.
#[must_use]
pub fn rendered_every_block<F: Float>(
    instance: Instance<F>,
    shape: Shape,
    config: RenderConfig,
    script: &[InputBlock],
) -> Vec<Vec<f64>> {
    rendered(instance, shape, config, script, Calls::EveryBlock).blocks
}

/// The node over `script` as the renderer calls it: what each block gave, and how often the node
/// was skipped and said it was idle.
///
/// # Panics
///
/// When the node panics.
#[must_use]
pub fn render_honouring_idle<F: Float>(
    instance: Instance<F>,
    shape: Shape,
    config: RenderConfig,
    script: &[InputBlock],
) -> Rendered {
    rendered(instance, shape, config, script, Calls::AsAGraph)
}
