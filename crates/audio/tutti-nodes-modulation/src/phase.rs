//! The phase a song position gives a wave.

use tutti_timeline::{Playback, Transport};
use tutti_units::{BeatDuration, Frame, Hz};

/// Two beats this close are one, as `tutti-timeline` counts its grid lines: far below a frame.
const LINE_TOLERANCE: f64 = 1e-9;

/// The cycles of `length` beats that have passed at `frame`, and the rate they pass at there: 0 while
/// the transport is stopped.
///
/// A cycle starts on each line of the transport's grid of `length`, the lines
/// `Transport::next_grid_frame` gives: every `length` from the meter change in force, each change a
/// line. The cycles before a change are counted as if its beat ended one, so a place in the song has
/// one count wherever playback came from. A length that is not above zero and finite has no cycle.
pub(crate) fn cycles_at(transport: &Transport, frame: Frame, length: BeatDuration) -> (f64, Hz) {
    let length = length.get();
    if !(length > 0.0 && length.is_finite()) {
        return (0.0, Hz::ZERO);
    }
    let position = transport.position_at(frame);
    let changes = transport.meter_map().changes();
    let after = changes.partition_point(|change| change.beat <= position.beat);
    let origin = changes[after.saturating_sub(1)].beat.get();
    let before = ((origin - LINE_TOLERANCE) / length).ceil();
    let mut cycles = before + (position.beat.get() - origin) / length;
    if (cycles - cycles.round()).abs() * length < LINE_TOLERANCE {
        cycles = cycles.round();
    }
    let rate = match transport.playback() {
        Playback::Stopped { .. } => Hz::ZERO,
        Playback::Playing { .. } => Hz::new(position.tempo.get() / 60.0 / length),
    };
    (cycles, rate)
}
