//! Which input frame an inlet played at which output frame.

use crate::ClockRatio;
use bytemuck::{Pod, Zeroable};
use tutti_rt_seqlock::{Attempt, SeqLockReader, SeqLockWriter};
use tutti_units::{Frame, SampleSpan};

/// One pair of an inlet's two streams: at output frame [`output`](Self::output) the node played
/// input frame [`input`](Self::input).
///
/// `output` is a frame of the graph's outputs, the numbering a tap downstream stamps its frames
/// with and [`Io::output_frame`](tutti_graph_node::Io::output_frame) gives.
///
/// `input` counts the frames the [`InletWriter`](crate::InletWriter) accepted, from 0, whether the
/// node played them or a start dropped them: the first frame of the first accepted push is frame
/// 0. A push the writer refused has no number; a producer that drops what is refused counts that
/// itself. It has a fraction where the node resamples, and the resampler's delay is already in it.
///
/// # Carrying it to another frame
///
/// At output frame `output + n` the node plays input `input + n * ratio`, with `ratio` the input
/// frames per output frame, 1 for the plain inlet. It is exact at `output`, and for the plain inlet
/// at every frame until the ring runs dry. The following inlet's ratio moves once a block, within
/// the [`ClockRatio`] band, so `n` frames away the figure is off by at most the ratio's change
/// since, 2000 ppm of `n` at the very most; take the newest reading and carry it as little as
/// possible. Nothing carries across a gap: after the ring ran dry, which the losses show, the pair
/// from before it says nothing about what follows. Nor does it carry across a jump of the graph's
/// output frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InletPosition {
    /// The frame of the graph's outputs.
    pub output: Frame,
    /// The input frame played there, counted in accepted frames from 0.
    pub input: SampleSpan,
    /// The input frames per output frame from there.
    pub ratio: ClockRatio,
}

/// The [`InletPosition`] a node last wrote, read from any thread. Clones read the same cell.
#[derive(Clone)]
pub struct InletPositions {
    cell: SeqLockReader<Raw>,
}

impl InletPositions {
    /// The pair of the last block that played a frame, its three figures from that one block;
    /// `None` before the node played one.
    ///
    /// After the ring ran dry it stays the pair from before the gap until a frame of the new start
    /// is played.
    #[must_use]
    pub fn latest(&self) -> Option<InletPosition> {
        loop {
            match self.cell.read_once() {
                Attempt::Unwritten => return None,
                Attempt::Stable(_, raw) => {
                    return Some(InletPosition {
                        output: Frame::new(raw.output),
                        input: SampleSpan::clamped(raw.input),
                        ratio: ClockRatio::clamped(raw.ratio),
                    });
                }
                Attempt::Torn => std::thread::yield_now(),
            }
        }
    }
}

impl core::fmt::Debug for InletPositions {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_tuple("InletPositions")
            .field(&self.latest())
            .finish()
    }
}

#[derive(Clone, Copy, Debug, Pod, Zeroable)]
#[repr(C)]
struct Raw {
    output: u64,
    input: f64,
    ratio: f64,
}

/// The one writer of an [`InletPositions`]' cell, on the audio thread.
pub(crate) struct PositionWriter {
    cell: SeqLockWriter<Raw>,
}

impl PositionWriter {
    /// Replaces the pair. Does not allocate, free, lock or wait.
    pub(crate) fn set(&mut self, position: InletPosition) {
        self.cell.write(Raw {
            output: position.output.get(),
            input: position.input.get(),
            ratio: position.ratio.get(),
        });
    }
}

/// A cell with no pair yet: its writer and a reader.
pub(crate) fn positions() -> (PositionWriter, InletPositions) {
    let cell = SeqLockWriter::new();
    let reader = InletPositions {
        cell: cell.reader(),
    };
    (PositionWriter { cell }, reader)
}
