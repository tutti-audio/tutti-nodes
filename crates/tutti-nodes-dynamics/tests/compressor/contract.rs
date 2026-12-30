//! The checks every node passes, with the signal as its key and with a side-chain.

use tutti_buffers::{ChannelMap, Float};
use tutti_graph_contract::{
    Instance, LatencyBy, Shape, f32_agrees_with_f64, idle_is_honest, latency_is_as_declared,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, process_does_not_allocate,
    silent_control_equals_knob, writes_every_output_sample,
};
use tutti_graph_node::RenderConfig;
use tutti_nodes_dynamics::{Compressor, Key};
use tutti_units::{CompressionRatio, Db, Seconds};

use crate::idle::idle_script;
use crate::support::{OWN, SIDE_CHAIN};

/// A compressor whose cells move to new values before every block, so a check also covers a
/// cell that changes. The makeup moves only when `makeup` says so.
pub(crate) fn moving<F: Float>(map: ChannelMap, key: Key, makeup: bool) -> Instance<F> {
    moving_every(map, key, makeup, 1)
}

/// [`moving`] with the cells moved once every `blocks` blocks.
fn moving_every<F: Float>(map: ChannelMap, key: Key, makeup: bool, blocks: usize) -> Instance<F> {
    let (node, controls) = Compressor::<F>::new(map, key);
    Instance::new(node).with_tweak(move |block| {
        let block = block / blocks;
        controls
            .threshold
            .store(Db::new(-6.0 * (1 + block % 5) as f64));
        controls
            .ratio
            .store(CompressionRatio::new(1.0 + (block % 4) as f64).unwrap());
        controls
            .attack
            .store(Seconds::new(0.001 * (1 + block % 3) as f64));
        controls
            .release
            .store(Seconds::new(0.001 * (1 + block % 5) as f64));
        if makeup {
            controls.makeup.store(Db::new((block % 4) as f64));
        }
    })
}

fn every_check<F: Float>(map: ChannelMap, key: Key, shape: Shape) {
    let config = RenderConfig::default();
    let make = || moving::<F>(map, key, true);
    writes_every_output_sample(make, shape, config).unwrap();
    non_finite_input_does_not_latch(make, shape, config).unwrap();
    latency_is_as_declared(make, shape, config, LatencyBy::Onset).unwrap();
    silent_control_equals_knob(make, shape, config).unwrap();
    output_does_not_depend_on_the_cut(make, shape, config).unwrap();
    process_does_not_allocate(make, shape, config).unwrap();
}

#[test]
fn the_compressor_passes_the_checks_on_its_own_signal() {
    every_check::<f32>(ChannelMap::MONO, Key::Own, OWN);
    every_check::<f64>(ChannelMap::STEREO, Key::Own, OWN);
}

#[test]
fn the_compressor_passes_the_checks_with_a_side_chain() {
    every_check::<f32>(ChannelMap::STEREO, Key::SideChain, SIDE_CHAIN);
    every_check::<f64>(ChannelMap::MONO, Key::SideChain, SIDE_CHAIN);
}

/// The bound on the difference of the f32 and f64 output of a compressor fed noise of amplitude
/// 0.5 while its cells move: a few units in the last place of an f32 in a gain applied to a
/// signal below 1.
const WIDTH_BOUND: f64 = 1e-5;

#[test]
fn the_two_widths_play_the_same_stream() {
    let config = RenderConfig::default();
    for (key, shape) in [(Key::Own, OWN), (Key::SideChain, SIDE_CHAIN)] {
        f32_agrees_with_f64(
            || moving::<f32>(ChannelMap::STEREO, key, true),
            || moving::<f64>(ChannelMap::STEREO, key, true),
            shape,
            config,
            None,
            WIDTH_BOUND,
        )
        .unwrap();
    }
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them() {
    let config = RenderConfig::default();
    for (key, shape) in [(Key::Own, OWN), (Key::SideChain, SIDE_CHAIN)] {
        let summary = idle_is_honest(
            // A move that shortens the tail starts the count again, so the cells move 100 blocks
            // apart, longer than the ring-out.
            || moving_every::<f32>(ChannelMap::STEREO, key, false, 100),
            shape,
            config,
            &idle_script(64, key),
        )
        .unwrap();
        assert!(
            summary.skipped > 100,
            "{key:?}: the compressor was skipped in {} blocks",
            summary.skipped
        );
    }
}
