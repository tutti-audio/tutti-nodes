//! The rigs the tests of the taps share.

use tutti_buffers::{ChannelMap, Float, MaxBlock};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    Alignment, Arrival, AudioInput, EventInput, Node, OutputFrame, RenderConfig, RenderMode,
};
use tutti_nodes_contract::allocates_nothing;
use tutti_units::{Frame, SampleRate, Samples};

pub(crate) const MAX_BLOCK: usize = 64;

pub(crate) fn config() -> RenderConfig {
    RenderConfig::new(
        SampleRate::HZ_44100,
        MaxBlock::new(Samples::new(MAX_BLOCK)).unwrap(),
        RenderMode::Realtime,
    )
}

/// The rig over `node`.
pub(crate) fn rig<F: Float>(node: &mut impl Node<F>) -> NodeRig<F> {
    NodeRig::prepare(node, config()).expect("the tap prepares")
}

/// The one audio input of a tap.
pub(crate) fn audio_input<F: Float>(rig: &NodeRig<F>) -> AudioInput {
    rig.declaration().audio_inputs().indices::<1>().unwrap()[0]
}

/// The one event input of a tap.
pub(crate) fn event_input<F: Float>(rig: &NodeRig<F>) -> EventInput {
    rig.declaration().event_inputs().indices::<1>().unwrap()[0]
}

/// Runs one block of `frames` frames whose output frame is `start`, with the allocation gate on.
pub(crate) fn run<F: Float>(rig: &mut NodeRig<F>, frames: usize, start: u64) {
    let output = OutputFrame::new(
        Frame::new(start),
        Alignment::new(Samples::ZERO),
        Arrival::new(Samples::ZERO),
    );
    allocates_nothing(|| rig.run(Samples::new(frames), output)).expect("the rig runs the block");
    assert_eq!(rig.panic_message(), None, "the tap does not panic");
}

/// The sample of channel `channel` at output frame `frame`: exact in both widths.
pub(crate) fn sample<F: Float>(channel: usize, frame: u64) -> F {
    F::from_design(frame as f64 * 4.0 + channel as f64)
}

/// Fills the input of the block that starts at output frame `start` with [`sample`].
pub(crate) fn fill<F: Float>(rig: &mut NodeRig<F>, port: AudioInput, frames: usize, start: u64) {
    let mut planes = rig.audio_input_mut(port);
    for channel in 0..planes.channels().count() {
        for frame in 0..frames {
            planes.plane_mut(channel)[frame] = sample(channel, start + frame as u64);
        }
    }
}

pub(crate) const STEREO: ChannelMap = ChannelMap::STEREO;
