//! [`DelayClock`]: the time the echoes of a [`MidiDelay`](crate::MidiDelay) are kept in.

use core::cmp::Ordering;
use core::ops::Range;

use tutti_timeline::tutti_tempo::{FRAME_TOLERANCE, first_frame_at_or_after};
use tutti_timeline::{Playback, RunCursor, Transport};
use tutti_units::{Beat, Frame, Seconds};

use crate::stepper::first_jump;

/// A time on the clock: frames when the delay is free, and beats passed when it is synced.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Due(pub(crate) f64);

impl PartialEq for Due {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Due {}

impl PartialOrd for Due {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Due {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

/// The beats a synced delay has passed through, which a seek and a loop wrap do not move.
///
/// Within a span it advances as the song position does, by the tempo map; at a jump it goes on by
/// the one frame the jump takes; and where the position does not move (a stopped transport, and
/// the frames before the one playback counts from) it advances at the tempo of that position.
#[derive(Debug, Default)]
pub(crate) struct DelayClock {
    /// Where the transport jumps, span after span.
    jumps: RunCursor,
    /// The next jump ahead in the span, and the frame the span ends before.
    next_jump: Option<u64>,
    end: u64,
    /// The frame `beats` is the time of.
    at: u64,
    beats: f64,
}

impl DelayClock {
    /// Starts the frames of `span` under `transport`. A span that does not follow the one before
    /// it goes on from the same time.
    pub(crate) fn begin(&mut self, transport: &Transport, span: Range<Frame>) {
        self.at = span.start.get();
        self.end = span.end.get();
        self.next_jump = match transport.playback() {
            Playback::Playing { .. } => first_jump(self.jumps.runs(transport, span)),
            Playback::Stopped { .. } => None,
        };
    }

    /// The frame the clock is on.
    pub(crate) fn frame(&self) -> u64 {
        self.at
    }

    /// The next jump before `to`, if there is one.
    pub(crate) fn jump_before(&self, to: u64) -> Option<u64> {
        self.next_jump.filter(|&jump| jump < to)
    }

    /// The time at `frame`, with no jump after the clock's own frame and up to it.
    pub(crate) fn time(&self, transport: &Transport, frame: u64) -> f64 {
        if frame <= self.at {
            return self.beats;
        }
        let since = since(transport);
        let still = since.min(frame).saturating_sub(self.at);
        let mut beats = self.beats + still as f64 * one_frame(transport, self.at);
        if frame > since {
            let from = self.at.max(since);
            beats += beat(transport, frame) - beat(transport, from);
        }
        beats
    }

    /// Moves the clock to `frame`, with no jump after its own frame and up to it.
    pub(crate) fn move_to(&mut self, transport: &Transport, frame: u64) {
        if frame <= self.at {
            return;
        }
        let last = frame - 1;
        let jumps = |at: u64| transport.position_at(Frame::new(at)).jumps;
        self.beats = if jumps(frame) == jumps(last) {
            self.time(transport, frame)
        } else {
            // `frame` reads past the jump: the frame it takes goes by the tempo before it.
            self.time(transport, last) + one_frame(transport, last)
        };
        self.at = frame;
    }

    /// Takes the jump the clock is at or before, at its frame.
    pub(crate) fn take_jump(&mut self, transport: &Transport) {
        if let Some(jump) = self.next_jump {
            self.move_to(transport, jump);
            // A cursor that has read nothing flags no first frame: the jumps after `jump`.
            let ahead = Frame::new(jump)..Frame::new(self.end);
            self.next_jump = first_jump(RunCursor::default().runs(transport, ahead));
        }
    }

    /// The first frame from the clock's own at which the time is `due`, which is at or before the
    /// time of `last`, the last frame before a jump.
    pub(crate) fn frame_of(&self, transport: &Transport, due: f64, last: u64) -> u64 {
        let left = due - self.beats;
        if left <= 0.0 {
            return self.at;
        }
        let since = since(transport);
        let from = self.at.max(since);
        let at_from = self.time(transport, from);
        let frame = if from <= last && due > at_from {
            let target = Beat::new(beat(transport, from) + (due - at_from));
            transport
                .next_frame_at(target, Frame::new(from))
                .map_or(last, Frame::get)
        } else {
            let frames = left / one_frame(transport, self.at);
            // Frames ahead, so the figure is not negative.
            self.at
                .saturating_add(first_frame_at_or_after(frames).max(0) as u64)
        };
        frame.clamp(self.at, last)
    }
}

/// The frame playback counts from, past every frame for a stopped transport.
fn since(transport: &Transport) -> u64 {
    match transport.playback() {
        Playback::Playing { since, .. } => since.get(),
        Playback::Stopped { .. } => u64::MAX,
    }
}

fn beat(transport: &Transport, frame: u64) -> f64 {
    transport.position_at(Frame::new(frame)).beat.get()
}

/// The beats that pass in the frame at `frame`, by the tempo map.
pub(crate) fn one_frame(transport: &Transport, frame: u64) -> f64 {
    let from = transport.position_at(Frame::new(frame)).beat;
    let mut view = transport.tempo_map().view(transport.sample_rate());
    let next = view.seconds_at(from) + Seconds::new(1.0 / transport.sample_rate().get());
    view.beat_at_seconds(next).get() - from.get()
}

/// How far from a time of `beats` per frame a time may be and be on its frame.
pub(crate) fn tolerance(beats_per_frame: f64) -> f64 {
    FRAME_TOLERANCE * beats_per_frame
}
