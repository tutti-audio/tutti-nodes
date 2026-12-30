//! What the tests of the reverb nodes share: the helpers of the contract crate, the impulse
//! response of a node and the figures read off it.

use tutti_buffers::{Float, MaxBlock};
use tutti_graph_contract::{InputBlock, Instance, Shape, Source};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, Node, OutputFrame, RenderConfig, RenderMode};
use tutti_nodes_contract::render_honouring_idle;
pub(crate) use tutti_nodes_contract::{assert_near, channel, played};
use tutti_units::{Frame, SampleRate, Samples, Tail};

/// The sample rate of `RenderConfig::default()`.
pub(crate) const RATE: f64 = 48_000.0;

/// The frames of a block of the scripts.
pub(crate) const BLOCK: usize = 64;

/// The configuration of the default but at `rate`: a reverb's rest comes after seconds of audio,
/// and a low rate keeps a test that runs the silence to it short.
pub(crate) fn config_at(rate: SampleRate) -> RenderConfig {
    RenderConfig::new(
        rate,
        MaxBlock::new(tutti_units::Samples::new(512)).unwrap(),
        RenderMode::Realtime,
    )
}

/// The calls of `BLOCK` frames that follow the call the dsp's own runner is at rest in, of `silent`
/// calls after the one that holds the impulse: a node that reports idle when its runner is at rest
/// `rest` frames after the impulse skips the calls after that one.
pub(crate) fn blocks_after_rest(rest: usize, silent: usize) -> usize {
    silent + 1 - rest.div_ceil(BLOCK)
}

/// A graph frame far into a stream: 16 times 2^20 frames and 5, which no chunk of the dsp starts on.
pub(crate) const FAR: u64 = 16 * (1 << 20) + 5;

/// The signal of a call that starts at graph frame `start`, `frames` long.
pub(crate) fn noise_at(start: u64, frames: usize) -> Vec<f32> {
    (start..start + frames as u64)
        .map(|frame| Source::Noise(0.5).sample_at(0, 0, frame) as f32)
        .collect()
}

/// One call of the node of `rig` at graph frame `start` with `signal` on its signal input and
/// silence on its control inputs, an input of zeros marked silent. The two planes of its output.
pub(crate) fn call(rig: &mut NodeRig<f32>, start: u64, signal: &[f32]) -> [Vec<f32>; 2] {
    let ports: Vec<_> = rig
        .declaration()
        .audio_inputs()
        .iter()
        .map(|(port, _)| port)
        .collect();
    for (index, port) in ports.into_iter().enumerate() {
        let mut planes = rig.audio_input_mut(port);
        planes.plane_mut(0)[..signal.len()].fill(0.0);
        if index == 0 {
            planes.plane_mut(0)[..signal.len()].copy_from_slice(signal);
        }
        if index > 0 || signal.iter().all(|&x| x == 0.0) {
            rig.silence_audio_input(port);
        }
    }
    let output = OutputFrame::new(
        Frame::new(start),
        Alignment::new(Samples::ZERO),
        Arrival::new(Samples::ZERO),
    );
    rig.run(Samples::new(signal.len()), output).unwrap();
    let port = rig.declaration().audio_outputs().iter().next().unwrap().0;
    let planes = rig.audio_output(port);
    [0, 1].map(|c| planes.plane(c)[..signal.len()].to_vec())
}

/// The output of `make()` over `script`, its blocks end to end, called as the renderer calls it: the
/// node is skipped while it is idle. Panics unless the node is already skipped at block `write`, so
/// that what is written there lands in a skip.
pub(crate) fn played_with_a_write_in_a_skip<F: Float>(
    make: impl Fn() -> Instance<F>,
    shape: Shape,
    script: &[InputBlock],
    write: usize,
) -> Vec<f64> {
    let before = render_honouring_idle(make(), shape, RenderConfig::default(), &script[..write]);
    assert!(before.skipped > 0, "not skipped before block {write}");
    render_honouring_idle(make(), shape, RenderConfig::default(), script)
        .blocks
        .into_iter()
        .flatten()
        .collect()
}

/// The node of `instance`, at no pre-delay and rendered at `rate`, rung out from an impulse in blocks of one frame, reports
/// idle in the call that brings the silent frames to `tail`, the dsp's own figure for its reverb, and
/// the two frames of the pre-delay's read: it is called for that many frames after the impulse and
/// skipped from the next.
pub(crate) fn assert_reports_at_the_tail(
    instance: Instance<f64>,
    shape: Shape,
    rate: SampleRate,
    tail: Tail,
) {
    let Tail::Finite(tail) = tail else {
        panic!("the dsp's tail is not finite: {tail:?}");
    };
    let want = tail.get() + 2;
    let silent = want + 100;
    let mut script = vec![InputBlock::new(1, Source::Impulse(0), Source::Silence)];
    script.extend(vec![
        InputBlock::new(1, Source::Silence, Source::Silence);
        silent
    ]);
    let rendered = render_honouring_idle(instance, shape, config_at(rate), &script);
    assert_eq!(
        silent - rendered.skipped,
        want,
        "frames called after the impulse"
    );
}

/// The output channels of `node` over `frames` frames after an impulse at frame 0 on every channel
/// of its signal input, the control inputs silent.
pub(crate) fn impulse_response<F: Float>(
    node: impl Node<F> + 'static,
    shape: Shape,
    channels: usize,
    frames: usize,
) -> Vec<Vec<f64>> {
    let steps =
        vec![InputBlock::new(BLOCK, Source::Impulse(0), Source::Silence); frames.div_ceil(BLOCK)];
    let out = played(Instance::new(node), shape, &steps);
    (0..channels)
        .map(|c| {
            let mut one = channel(&out, BLOCK, channels, c);
            one.truncate(frames);
            one
        })
        .collect()
}

/// The first frame whose sample is not exactly zero.
pub(crate) fn first_nonzero(signal: &[f64]) -> Option<usize> {
    signal.iter().position(|&y| y != 0.0)
}

/// The time in seconds, from the first sound of `response`, at which its energy decay curve first
/// falls 60 dB under its start: Schroeder's backward integration of the squared response, `edc[n] = sum over m >= n of
/// response[m]^2`.
pub(crate) fn schroeder_t60(response: &[f64]) -> f64 {
    let mut edc = vec![0.0; response.len()];
    let mut sum = 0.0;
    for (n, y) in response.iter().enumerate().rev() {
        sum += y * y;
        edc[n] = sum;
    }
    let total = edc[0];
    let at = edc
        .iter()
        .position(|&e| e <= total * 1e-6)
        .expect("the response falls 60 dB inside the window");
    let start = first_nonzero(response).expect("the response has sound");
    (at - start) as f64 / RATE
}

/// The normalised correlation of two streams at lag 0.
pub(crate) fn correlation(a: &[f64], b: &[f64]) -> f64 {
    let dot: f64 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let (energy_a, energy_b): (f64, f64) =
        (a.iter().map(|x| x * x).sum(), b.iter().map(|y| y * y).sum());
    dot / (energy_a * energy_b).sqrt()
}

/// What every reverb with a `frozen` setting does with it. `make(at)` builds the node at its
/// defaults, with the setting written to `true` at output frame `at` when there is one, and
/// `channels` is its output width.
pub(crate) mod freeze {
    use super::{BLOCK, played};
    use tutti_graph_contract::{InputBlock, Instance, Shape, Source, idle_is_honest};
    use tutti_graph_node::RenderConfig;
    use tutti_nodes_contract::render_honouring_idle;
    use tutti_units::SampleRate;

    /// The frame the setting is written at: inside the stretch 2592 to 2608 of the grid of 16.
    const WRITE: u64 = 2_596;
    /// The next multiple of 16.
    const GRID_POINT: usize = 2_608;

    /// The output of a render of noise for 50 blocks, then silence for 3000.
    fn rendered(
        make: &impl Fn(Option<u64>) -> Instance<f64>,
        shape: Shape,
        written_at: Option<u64>,
        channels: usize,
    ) -> Vec<Vec<f64>> {
        let mut script = vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); 50];
        script.extend(vec![
            InputBlock::new(BLOCK, Source::Silence, Source::Silence);
            3_000
        ]);
        let out = played(make(written_at), shape, &script);
        planes(&out, script.len(), written_at, channels)
    }

    /// The channels of `out`, which holds `blocks` blocks of `BLOCK` frames of `channels` planes
    /// each, the block that `cut` falls inside played as two pieces.
    fn planes(out: &[f64], blocks: usize, cut: Option<u64>, channels: usize) -> Vec<Vec<f64>> {
        let mut planes = vec![Vec::new(); channels];
        let mut at = 0;
        for block in 0..blocks {
            let start = (block * BLOCK) as u64;
            let pieces = match cut {
                Some(frame) if frame > start && frame < start + BLOCK as u64 => {
                    let head = (frame - start) as usize;
                    vec![head, BLOCK - head]
                }
                _ => vec![BLOCK],
            };
            for frames in pieces {
                for plane in &mut planes {
                    plane.extend_from_slice(&out[at..at + frames]);
                    at += frames;
                }
            }
        }
        planes
    }

    fn energy(signal: &[f64]) -> f64 {
        signal.iter().map(|y| y * y).sum()
    }

    /// A write inside a stretch changes nothing before the next grid point, and from there the
    /// reverb holds what is in it: it rings on at the energy it had, where the same reverb thawed
    /// has fallen away.
    pub(crate) fn a_write_is_taken_at_the_next_grid_point(
        make: impl Fn(Option<u64>) -> Instance<f64>,
        shape: Shape,
        channels: usize,
    ) {
        let thawed = rendered(&make, shape, None, channels);
        let frozen = rendered(&make, shape, Some(WRITE), channels);
        for (before, after) in thawed.iter().zip(&frozen) {
            assert!(
                before[..GRID_POINT]
                    .iter()
                    .zip(after)
                    .all(|(a, b)| a.to_bits() == b.to_bits()),
                "the output moved before frame {GRID_POINT}: at {:?}",
                before
                    .iter()
                    .zip(after)
                    .position(|(a, b)| a.to_bits() != b.to_bits())
            );
            let first = before
                .iter()
                .zip(after)
                .position(|(a, b)| a.to_bits() != b.to_bits());
            let first = first.expect("the write is heard");
            assert!(first >= GRID_POINT, "the output moved at {first}");
            // The last 0.2 s, 4 s after the noise, in which the thawed reverb has fallen under a
            // thousandth of the frozen one's energy.
            let end = before.len() - 9_600;
            assert!(
                energy(&after[end..]) > 1e3 * energy(&before[end..]),
                "frozen {:e} against thawed {:e}",
                energy(&after[end..]),
                energy(&before[end..])
            );
        }
    }

    /// A write while the node is skipped is heard from the first call after it, and honouring the
    /// reports gives the bits of dropping them: a reverb that has rung out holds nothing and a
    /// frozen one mutes its input, so the sound that follows the write gives exactly 0. The figure
    /// is read off a render that skips the node as the renderer does, so the write lands while the
    /// node is skipped.
    pub(crate) fn a_write_while_skipped_is_heard_from_the_first_call_after_it(
        make: impl Fn(Option<u64>) -> Instance<f32>,
        rate: SampleRate,
        shape: Shape,
        channels: usize,
    ) {
        // The stretches of silence in blocks, the same seconds at every rate.
        let at_rate = |blocks: usize| (blocks as f64 * rate.get() / 48_000.0).ceil() as usize;
        let config = super::config_at(rate);
        let sound = |n| vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); n];
        let silence = |n| vec![InputBlock::new(BLOCK, Source::Silence, Source::Silence); n];
        let mut script = sound(3);
        script.extend(silence(at_rate(10_000)));
        script.extend(sound(3));
        script.extend(silence(60));
        // The write is well inside the silence, long after the reverb has rung out and reported.
        let at = (3 + at_rate(6_000)) as u64 * BLOCK as u64;
        let summary = idle_is_honest(|| make(Some(at)), shape, config, &script).unwrap();
        assert!(
            summary.skipped > at_rate(500),
            "skipped in {} blocks",
            summary.skipped
        );
        // The peak of the left channel from the second stretch of sound on.
        let peak = |at| {
            let rendered = render_honouring_idle(make(at), shape, config, &script);
            assert!(
                rendered.skipped > at_rate(500),
                "skipped in {} blocks",
                rendered.skipped
            );
            let out: Vec<f64> = rendered.blocks.into_iter().flatten().collect();
            let heard = planes(&out, script.len(), at, channels);
            heard[0][heard[0].len() - 63 * BLOCK..]
                .iter()
                .fold(0.0, |peak: f64, y| peak.max(y.abs()))
        };
        let thawed = peak(None);
        assert!(thawed > 1e-4, "the thawed reverb is heard: {thawed:e}");
        let frozen = peak(Some(at));
        assert_eq!(frozen, 0.0, "the frozen reverb mutes its input");
    }

    /// A frozen reverb with sound in it is never skipped or reported idle, and honouring its
    /// reports gives the bits of dropping them: the loop at gain one never fades, so it is never at
    /// rest, whatever the silence it is given.
    pub(crate) fn a_frozen_reverb_with_sound_in_it_is_never_idle(
        make: impl Fn(Option<u64>) -> Instance<f32>,
        shape: Shape,
    ) {
        let mut script = vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); 3];
        script.extend(vec![
            InputBlock::new(BLOCK, Source::Silence, Source::Silence);
            600
        ]);
        let at = 2 * BLOCK as u64;
        let summary =
            idle_is_honest(|| make(Some(at)), shape, RenderConfig::default(), &script).unwrap();
        assert_eq!(summary.skipped, 0, "a frozen reverb is never skipped");
        let rendered =
            render_honouring_idle(make(Some(at)), shape, RenderConfig::default(), &script);
        assert_eq!(
            rendered.reported, 0,
            "the loop holds sound, it is not at rest"
        );
    }
}
