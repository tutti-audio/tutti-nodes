//! What the tests share.

use tutti_events::Timed;
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::midi::{first_address, midi2_ump, timed};
use tutti_ump::Ump;
use tutti_ump::midi2::ChannelVoice;

/// The frames of each block the streams are read in.
pub(crate) const BLOCK: usize = 64;

/// A MIDI 2.0 message to the first channel of the first Group, at `frame` of the script.
pub(crate) fn sent(frame: u64, message: ChannelVoice) -> Timed<Ump> {
    timed(frame, midi2_ump(first_address(), message))
}

/// The sample rate of the default configuration, which the figures in frames are stated at.
pub(crate) fn rate() -> f64 {
    let rate = RenderConfig::default().sample_rate().get();
    assert_eq!(rate, 48_000.0, "the figures of these tests are at 48 kHz");
    rate
}

/// Panics unless every frame of `stream` is within `bound` of `want` of that frame.
pub(crate) fn assert_stream(stream: &[f64], want: impl Fn(usize) -> f64, bound: f64, what: &str) {
    for (frame, &got) in stream.iter().enumerate() {
        let want = want(frame);
        assert!(
            (got - want).abs() <= bound,
            "{what}: frame {frame}: got {got}, want {want}"
        );
    }
}
