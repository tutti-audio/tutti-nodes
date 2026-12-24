//! The frames of a span at which the position of a transport jumps, as every effect that follows
//! one reads them.

use core::ops::Range;

use tutti_timeline::{Jumped, Jumps, Transport};
use tutti_units::Frame;

/// The most jumps of one span: the seek and the wraps a transport lists, and one at its start.
const CAPACITY: usize = Jumped::CAPACITY + 1;

/// The jumps of a transport still ahead in the span, the next one first.
#[derive(Debug, Default)]
pub(crate) struct Jumping {
    frames: [u64; CAPACITY],
    len: usize,
    /// The count at the last frame of the span before.
    seen: Option<Jumps>,
}

impl Jumping {
    /// Reads the jumps of `span`. A snapshot taken into force since the last span, with a seek,
    /// is a jump on the first frame.
    pub(crate) fn find(&mut self, transport: &Transport, span: Range<Frame>) {
        self.len = 0;
        let (start, end) = (span.start.get(), span.end.get());
        if end <= start {
            return;
        }
        let jumps_at = |frame: u64| transport.position_at(Frame::new(frame)).jumps;
        if self.seen.is_some_and(|seen| seen != jumps_at(start)) {
            self.push(start);
        }
        for frame in transport
            .jumps_between(Frame::new(start + 1), span.end)
            .frames()
        {
            let at = frame.get();
            if jumps_at(at) != jumps_at(at - 1) {
                self.push(at);
            }
        }
        self.seen = Some(jumps_at(end - 1));
    }

    /// Forgets the jumps ahead.
    pub(crate) fn clear(&mut self) {
        self.len = 0;
    }

    /// The frame of the next jump ahead.
    pub(crate) fn next(&self) -> Option<u64> {
        (self.len > 0).then(|| self.frames[0])
    }

    /// Takes the next jump as done.
    pub(crate) fn pop(&mut self) {
        if self.len > 0 {
            self.frames.copy_within(1..self.len, 0);
            self.len -= 1;
        }
    }

    fn push(&mut self, frame: u64) {
        if self.len < CAPACITY {
            self.frames[self.len] = frame;
            self.len += 1;
        }
    }
}
