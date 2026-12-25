//! The frames the beats of a transport's meter fall on.

use tutti_dsp_synthesis::ClickKind;
use tutti_timeline::{Playback, Transport};
use tutti_units::{BeatDuration, Frame};

use crate::count_in::CountIn;

/// How far past a beat line a position is asked for its bar, so that a position a rounding short of
/// the line is not read as the beat before: far below a frame at any tempo a song has.
const PAST_THE_LINE: BeatDuration = BeatDuration::new(1e-6);

/// Calls `on_beat` for each frame of `first..end` on which a beat of the meter falls while the
/// transport plays, in order, with the click of that beat: an accent on the first beat of a bar.
///
/// The beats of a signature are the lines of the transport's grid of its beat length, which starts
/// anew at each change of signature. A loop wrap or a seek inside the span ends one stretch of
/// beats and starts another, under the signature in force there.
pub(crate) fn beats(
    transport: &Transport,
    first: Frame,
    end: Frame,
    mut on_beat: impl FnMut(Frame, ClickKind),
) {
    if !matches!(transport.playback(), Playback::Playing { .. }) {
        return;
    }
    let meter = transport.meter_map();
    let mut from = first;
    // Each turn moves `from` on by a frame or more.
    while from < end {
        let next = Frame::new(from.get() + 1);
        let jump = transport.jumps_between(next, end).frames().first().copied();
        let jump = jump.unwrap_or(end);
        let grid = meter.signature_at(transport.position_at(from).beat);
        match transport.next_grid_frame(grid.beat_length(), from) {
            Some(frame) if frame < jump => {
                let bar = meter.bar_at(transport.position_at(frame).beat + PAST_THE_LINE);
                let kind = if bar.beat_in_bar.get() == 1 {
                    ClickKind::Accent
                } else {
                    ClickKind::Normal
                };
                on_beat(frame, kind);
                from = Frame::new(frame.get() + 1);
            }
            _ => from = jump,
        }
    }
}

/// Calls `on_beat` for each frame of `first..end` with a click, in order: the beats of `count_in`
/// on the frames the transport does not move, and the beats of the song.
pub(crate) fn clicks(
    transport: &Transport,
    count_in: Option<CountIn>,
    first: Frame,
    end: Frame,
    mut on_beat: impl FnMut(Frame, ClickKind),
) {
    for (span, now) in transport.spans(first..end) {
        if let Some(count_in) = count_in {
            let until = match now.playback() {
                Playback::Playing { since, .. } => span.end.min(since),
                Playback::Stopped { .. } => span.end,
            };
            // It counts at the tempo and the meter of the place the song starts from.
            let song = transport.at(count_in.play_at);
            count_in.beats(song, span.start, until, &mut on_beat);
        }
        beats(now, span.start, span.end, &mut on_beat);
    }
}
