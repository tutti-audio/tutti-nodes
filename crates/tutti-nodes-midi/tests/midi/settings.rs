//! The setting of each node: pending until a block has used it.

use assert_no_alloc::assert_no_alloc;
use tutti_graph_node::{Alignment, Arrival, Node, OutputFrame, RenderConfig, testing::NodeRig};
use tutti_nodes_midi::{
    Arpeggiator, ChannelMap, ClipPlayer, MidiFilter, Pass, Pattern, Routes, Setting, VelocityCurve,
    VelocityLaw,
};
use tutti_units::{Frame, Hz, Samples};

use crate::time::session;

/// Sets `value` before and after `node` is prepared, and checks that each is applied by the block
/// that follows and not before. Neither the blocks nor their taking of a value allocates.
#[track_caller]
fn pending_until_a_block<T: Clone + Send + Sync + 'static>(
    mut node: impl Node<f32>,
    setting: &Setting<T>,
    value: T,
) {
    let before = setting.set(value.clone());
    let mut rig = NodeRig::prepare(&mut node, RenderConfig::default()).unwrap();
    assert!(!setting.running().generation.has_reached(before), "prepare");
    let mut block = |number: u64| {
        let frames = Samples::new(64);
        let at = OutputFrame::new(Frame::new(64 * number), Alignment::ZERO, Arrival::ZERO);
        assert_no_alloc(|| rig.run(frames, at)).unwrap();
    };
    block(0);
    assert!(
        setting.running().generation.has_reached(before),
        "the first block"
    );
    let after = setting.set(value);
    assert!(
        !setting.running().generation.has_reached(after),
        "no block yet"
    );
    block(1);
    assert!(
        setting.running().generation.has_reached(after),
        "the next block"
    );
}

#[test]
fn routes_are_pending_until_a_block() {
    let (node, controls) = ChannelMap::new(Routes::identity());
    pending_until_a_block(node, &controls.routes, Routes::identity());
}

#[test]
fn a_pass_is_pending_until_a_block() {
    let (node, controls) = MidiFilter::new(Pass::default());
    pending_until_a_block(node, &controls.pass, Pass::default());
}

#[test]
fn a_velocity_law_is_pending_until_a_block() {
    let (node, controls) = VelocityCurve::new(VelocityLaw::default());
    pending_until_a_block(node, &controls.law, VelocityLaw::default());
}

#[test]
fn a_pattern_is_pending_until_a_block() {
    let (node, controls) = Arpeggiator::free(Hz::new(8.0), 0);
    pending_until_a_block(node, &controls.pattern, Pattern::Down);
}

#[test]
fn a_clip_is_pending_until_a_block() {
    let (node, controls) = ClipPlayer::new(session(), Default::default());
    pending_until_a_block(node, &controls.clip, Default::default());
}
