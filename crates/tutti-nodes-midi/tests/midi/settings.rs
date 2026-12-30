//! The setting of each node: pending until a block has used it.

use tutti_graph_node::{
    Alignment, Arrival, Node, OutputFrame, RenderConfig, Running, testing::NodeRig,
};
use tutti_nodes_contract::allocates_nothing;
use tutti_nodes_midi::tutti_rt_seqlock::Generation;
use tutti_nodes_midi::{
    Arpeggiator, ChannelMap, MidiClip, MidiClipConfig, MidiFilter, Pass, Pattern, Routes, Setting,
    VelocityCurve, VelocityLaw,
};
use tutti_units::{Beat, Frame, Hz, Samples};

use crate::time::session;

/// Sets `value` before and after `node` is prepared, and checks that each is applied by the block
/// that follows and not before. Neither the blocks nor their taking of a value allocates.
#[track_caller]
fn pending_until_a_block<T: Clone + Send + Sync + 'static>(
    node: impl Node<f32>,
    setting: &Setting<T>,
    value: T,
) {
    applied_by_the_next_block(node, || setting.set(value.clone()), || setting.running());
}

/// [`pending_until_a_block`] for a setting that `set` changes and `running` tells of.
#[track_caller]
fn applied_by_the_next_block(
    mut node: impl Node<f32>,
    set: impl Fn() -> Generation,
    running: impl Fn() -> Running,
) {
    let before = set();
    let mut rig = NodeRig::prepare(&mut node, RenderConfig::default()).unwrap();
    assert!(!running().generation.has_reached(before), "prepare");
    let mut block = |number: u64| {
        let frames = Samples::new(64);
        let at = OutputFrame::new(Frame::new(64 * number), Alignment::ZERO, Arrival::ZERO);
        allocates_nothing(|| rig.run(frames, at)).unwrap();
    };
    block(0);
    assert!(running().generation.has_reached(before), "the first block");
    let after = set();
    assert!(!running().generation.has_reached(after), "no block yet");
    block(1);
    assert!(running().generation.has_reached(after), "the next block");
    assert_eq!(running().since, Frame::new(64), "the block's first frame");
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
    let config = MidiClipConfig::new(Beat::ZERO);
    let (node, controls) = MidiClip::new(session(), Default::default(), config).unwrap();
    applied_by_the_next_block(
        node,
        || controls.set(controls.config()).unwrap(),
        || controls.running(),
    );
}
