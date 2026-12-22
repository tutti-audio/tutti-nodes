//! The counts a skip must not lose: the position of the bit crusher in its hold is counted from
//! frame 0 of the graph's outputs, over the frames the node is not called for.

use crate::support::Kind;
use tutti_buffers::{ChannelMap, MaxBlock};
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_nodes_contract::{
    Instance, Source, Step, first_call_equals_silence_before, idle_is_honest, render_honouring_idle,
};
use tutti_nodes_distortion::BitCrusher;
use tutti_units::{BitDepth, HoldFactor, SampleRate, Samples};

fn blocks_of(frames: usize) -> RenderConfig {
    RenderConfig::new(
        SampleRate::HZ_48000,
        MaxBlock::new(Samples::new(frames)).unwrap(),
        RenderMode::Realtime,
    )
}

/// Sound, `silent` frames of silence and sound, in blocks of `block` frames.
fn sound_silence_sound(block: usize, silent: usize) -> Vec<Step> {
    let step = |signal| Step::new(block, signal, Source::Silence);
    let mut script = vec![step(Source::Noise(0.5)); 12];
    script.extend(vec![step(Source::Silence); silent.div_ceil(block)]);
    script.extend(vec![step(Source::Noise(0.5)); 12]);
    script
}

fn crusher_of_hold(hold: f64) -> Instance<f64> {
    let (node, controls) = BitCrusher::<f64>::new(ChannelMap::MONO);
    controls.hold.store(HoldFactor::new(hold).unwrap());
    Instance::new(node)
}

#[test]
fn a_skipped_crusher_captures_on_the_frames_of_one_called_through_the_silence() {
    for block in [17, 61] {
        for hold in [3.0, 7.0] {
            let summary = idle_is_honest(
                || crusher_of_hold(hold),
                Kind::Crusher.shape(),
                blocks_of(block),
                &sound_silence_sound(block, 500),
            );
            assert!(summary.skipped > 0, "blocks of {block}, hold {hold}");
        }
    }
}

#[test]
fn a_crusher_first_called_late_plays_as_one_called_from_the_start() {
    for block in [17, 61] {
        for first in [3, 1_003] {
            first_call_equals_silence_before(
                || crusher_of_hold(7.0),
                Kind::Crusher.shape(),
                blocks_of(block),
                first,
            );
        }
    }
}

#[test]
fn a_hold_written_while_skipped_counts_the_whole_skip_at_the_new_hold() {
    // A hold of 1 reports idle in the first silent block, which ends at frame 192. A hold of 3
    // written at frame 320 is counted from that report: the values are captured on frame 191 and
    // every third frame after it. At 8 bits a level is a step of 1/128.
    let make = || {
        let (node, controls) = BitCrusher::<f64>::new(ChannelMap::MONO);
        controls.bits.store(BitDepth::new(8.0).unwrap());
        controls.hold.store(HoldFactor::new(1.0).unwrap());
        Instance::new(node).with_tweak_at(320, move || {
            controls.hold.store(HoldFactor::new(3.0).unwrap());
        })
    };
    let noise = Source::Noise(0.5);
    let step = |signal| Step::new(64, signal, Source::Silence);
    let mut script = vec![step(noise); 2];
    script.extend(vec![step(Source::Silence); 8]);
    script.extend(vec![step(noise); 2]);
    let rendered = render_honouring_idle(
        make(),
        Kind::Crusher.shape(),
        RenderConfig::default(),
        &script,
    );
    assert_eq!(rendered.skipped, 7);
    let resumed = 10 * 64;
    for (block, out) in rendered.blocks.iter().enumerate().skip(10) {
        for (n, &y) in out.iter().enumerate() {
            let frame = block * 64 + n;
            let captured = frame - (frame - 191) % 3;
            let x = if captured < resumed {
                0.0
            } else {
                noise.at(0, 0, captured as u64)
            };
            assert_eq!(y, (x * 128.0).round_ties_even() / 128.0, "frame {frame}");
        }
    }
}
