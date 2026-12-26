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
/// At output frame `output + n` the node plays input `input + n * ratio`. For a plain
/// [`Inlet`](crate::Inlet) that holds until the queue runs out. A
/// [`FollowingInlet`](crate::FollowingInlet) changes its ratio once a block, so the answer drifts
/// by at most 2000 ppm of `n`. Take the newest point and carry it as little as possible.
///
/// Nothing carries across a gap, after the queue ran out, or across a jump of the graph's output
/// frame.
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
    /// it gives `None` and a later call succeeds. After the queue ran out, it keeps the point from
    /// before the gap until the inlet plays again.
    #[must_use]
    pub fn latest(&self) -> Option<InletPosition> {
        let raw = self.cell.read()?;
        Some(InletPosition {
            output: Frame::new(raw.output),
            input: SampleSpan::clamped(raw.input),
            ratio: ClockRatio::clamped(raw.ratio),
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
