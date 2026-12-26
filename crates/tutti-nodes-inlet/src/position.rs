//! Which input frame an inlet played at which output frame.

use crate::ClockRatio;
use bytemuck::{Pod, Zeroable};
use tutti_rt_seqlock::{SeqLockReader, SeqLockWriter};
use tutti_units::{Frame, SampleSpan};

/// One point of the match between what was written and what was played: at output frame `output`
/// the node played input frame `input`.
///
/// # Carrying it to another frame
///
/// At output frame `output + n` the node plays input `input + n * ratio`, and
/// [`output_at`](Self::output_at) finds the output frame of an input frame that way. A
/// [`FollowingInlet`](crate::FollowingInlet) changes its ratio once a block, so the answer drifts
/// by at most 2000 ppm of `n`. Take the newest point and carry it as little as possible.
///
/// It holds from [`first_input`](Self::first_input) to [`end_input`](Self::end_input), between two
/// gaps in the sound. Nothing carries across a gap, or across a jump of the graph's output frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InletPosition {
    /// The frame of the graph's output, the numbering a tap records with.
    pub output: Frame,
    /// The input frame played there, counting the frames the writer accepted from 0.
    ///
    /// Frames dropped at a start are counted, and pushes that failed are not. It has a fraction
    /// where the node resamples, and the resampler's delay is already taken in.
    pub input: SampleSpan,
    /// The input frames per output frame from there on: 1 for the plain inlet.
    pub ratio: ClockRatio,
    /// The first input frame played since the last gap, or since the start.
    pub first_input: SampleSpan,
    /// The first input frame that is not played without a gap any more: the queue ran out, or the
    /// node's processor was dropped. `None` while the node plays.
    ///
    /// A graph drops the processor of a removed node at its next `reclaim`.
    ///
    /// A [`FollowingInlet`](crate::FollowingInlet) needs the frames after one to play it, so it
    /// ends about 30 frames before the last one it took.
    pub end_input: Option<SampleSpan>,
}

impl InletPosition {
    /// Returns the output frame at which the node plays input frame `input`, to the nearest frame.
    ///
    /// For a frame that is not played yet it is a guess, which holds if the queue does not run out
    /// before.
    ///
    /// Returns `None` for a frame on the other side of a gap, because its distance is not known,
    /// and for one before frame 0 of the graph. The last frame before a gap can be rounded to the
    /// first silent one.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::{ChannelMap, Interleaved};
    /// use tutti_nodes_inlet::Inlet;
    /// use tutti_units::{Frame, SampleRate, SampleSpan, Samples};
    /// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
    ///
    /// let (mut inlet, mut writer) =
    ///     Inlet::<f32>::new(ChannelMap::MONO, Samples::new(1024), SampleRate::HZ_48000);
    /// writer.push(Interleaved::mono(&[0.0; 100]))?;
    /// let mut rig = NodeRig::prepare(&mut inlet, RenderConfig::default())?;
    /// # let start = OutputFrame::new(Frame::new(500), Alignment::ZERO, Arrival::ZERO);
    /// rig.run(Samples::new(64), start)?; // the block that starts at output frame 500
    ///
    /// let point = writer.positions().latest().unwrap();
    /// assert_eq!(point.output_at(SampleSpan::clamped(40.0)), Some(Frame::new(540)));
    ///
    /// # let start = OutputFrame::new(Frame::new(564), Alignment::ZERO, Arrival::ZERO);
    /// rig.run(Samples::new(64), start)?; // only 36 frames are left for it
    /// let point = writer.positions().latest().unwrap();
    /// assert_eq!(point.output_at(SampleSpan::clamped(99.0)), Some(Frame::new(599)));
    /// assert_eq!(point.output_at(SampleSpan::clamped(100.0)), None);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn output_at(&self, input: SampleSpan) -> Option<Frame> {
        let is_past_end = self.end_input.is_some_and(|end| input >= end);
        if input < self.first_input || is_past_end {
            return None;
        }
        let distance = (input.get() - self.input.get()) / self.ratio.get();
        let output = self.output.get() as f64 + distance;
        (output >= 0.0).then(|| Frame::new(output.round() as u64))
    }
}

/// Reads the latest [`InletPosition`] of an inlet from any thread. Clones read the same inlet.
///
/// # Examples
///
/// A plain inlet after one block, run here alone, without a graph:
///
/// ```
/// use tutti_buffers::{ChannelMap, Interleaved};
/// use tutti_nodes_inlet::Inlet;
/// use tutti_units::{Frame, SampleRate, Samples};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
///
/// let (mut inlet, mut writer) =
///     Inlet::<f32>::new(ChannelMap::MONO, Samples::new(1024), SampleRate::HZ_48000);
/// let positions = writer.positions();
/// assert!(positions.latest().is_none()); // nothing played yet
///
/// writer.push(Interleaved::mono(&[0.0; 64]))?;
/// let mut rig = NodeRig::prepare(&mut inlet, RenderConfig::default())?;
/// # let start = OutputFrame::new(Frame::new(500), Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), start)?; // the block that starts at output frame 500
///
/// let point = positions.latest().unwrap();
/// assert_eq!(point.output, Frame::new(500));
/// assert_eq!(point.input.get(), 0.0); // the first frame written
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone)]
pub struct InletPositions {
    cell: SeqLockReader<Raw>,
}

impl InletPositions {
    /// Returns the point of the last block that played a frame, or `None` before there is one.
    ///
    /// It does not wait. In the rare case that the node is writing every time it tries (64 times),
    /// it gives `None` and a later call succeeds. After the sound ended, it keeps the point from
    /// before the gap until the inlet plays again, with the [end](InletPosition::end_input) set.
    #[must_use]
    pub fn latest(&self) -> Option<InletPosition> {
        let raw = self.cell.read()?;
        Some(InletPosition {
            output: Frame::new(raw.output),
            input: SampleSpan::clamped(raw.input),
            ratio: ClockRatio::clamped(raw.ratio),
            first_input: SampleSpan::clamped(raw.first_input),
            end_input: (raw.end_input != NO_END).then(|| SampleSpan::clamped(raw.end_input)),
        })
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
    first_input: f64,
    end_input: f64,
}

/// The end while the inlet plays. No input frame is negative.
const NO_END: f64 = -1.0;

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
            first_input: position.first_input.get(),
            end_input: position.end_input.map_or(NO_END, SampleSpan::get),
        });
    }

    /// Says that nothing from input frame `end` on is played without a gap, unless an end is set
    /// already. Does not allocate, free, lock or wait.
    pub(crate) fn end_at(&mut self, end: SampleSpan) {
        if let Some(latest) = self.cell.last().filter(|latest| latest.end_input == NO_END) {
            let end_input = end.get();
            self.cell.write(Raw {
                end_input,
                ..latest
            });
        }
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
