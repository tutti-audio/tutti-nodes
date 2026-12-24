//! The phase a song position gives a wave.

use tutti_nodes_control::transport_grid_position;
use tutti_timeline::{Playback, Transport};
use tutti_units::{BeatDuration, Frame, Hz};

/// The cycles of `length` beats that have passed at `frame`, and the rate they pass at there: 0 while
/// the transport is stopped.
///
/// A cycle is a span of the transport's grid of `length`: its index is the line in force and the
/// rest the fraction past it, so the cycles are whole on a line's frame. A length that is not above
/// zero and finite has no grid, and no cycle.
pub(crate) fn cycles_at(transport: &Transport, frame: Frame, length: BeatDuration) -> (f64, Hz) {
    let playing = matches!(transport.playback(), Playback::Playing { .. });
    let Some(at) = transport_grid_position(transport, length, frame) else {
        return (0.0, Hz::ZERO);
    };
    let rate = if playing {
        Hz::new(transport.position_at(frame).tempo.get() / 60.0 / length.get())
    } else {
        Hz::ZERO
    };
    (at.index as f64 + at.fraction, rate)
}
