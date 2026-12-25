//! The frames at which a node with a control input reads it.

use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, Float, Planes, PlanesMut};
use tutti_units::{Frame, Samples};

/// A control grid: a node reads a control input at every frame that is a multiple of `step`,
/// counted from frame 0 of the graph's outputs, and not at the first frame of each block.
///
/// Where the grid falls therefore depends on the frame (`Io::output_frame`) and never on where
/// the renderer cut the stream into blocks. A block that starts between two points begins with a
/// partial cell that keeps the target the previous block's last cell had, so the cells of a stream
/// are the same whatever the cut.
///
/// ```
/// use tutti_nodes_control::Grid;
/// use tutti_units::{Frame, Samples};
///
/// let cells: Vec<_> = Grid::new(16).cells(Frame::new(10), Samples::new(30)).collect();
/// assert_eq!(cells[0].range, 0..6);
/// assert!(!cells[0].on_grid);
/// assert_eq!(cells[1].range, 6..22);
/// assert!(cells[1].on_grid);
/// assert_eq!(cells[2].range, 22..30);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grid {
    step: usize,
}

/// A stretch of a block between two grid points.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GridCell {
    /// The frames of the block the stretch covers.
    pub range: Range<usize>,
    /// Whether the stretch starts on a grid point: the node reads its controls at `range.start`.
    pub on_grid: bool,
}

/// What a block's control inputs are doing, which decides how often [`Grid::reads`] has a node read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ControlInputs {
    /// Every control input is silent, so only a write to a cell can move a control.
    Silent,
    /// A control input carries a signal, which may move at every frame.
    Driven,
}

impl Grid {
    /// A grid of one point every `step` frames; a `step` of zero is one.
    #[must_use]
    pub const fn new(step: usize) -> Self {
        Self {
            step: if step == 0 { 1 } else { step },
        }
    }

    /// The stretches of a block of `frames` frames whose first frame is `first`, in order.
    pub fn cells(self, first: Frame, frames: Samples) -> impl Iterator<Item = GridCell> {
        // The step is a usize, so the remainder of the frame by it fits one.
        let into = (first.get() % self.step as u64) as usize;
        let lead = if into == 0 { 0 } else { self.step - into };
        let (step, frames) = (self.step, frames.get());
        let mut start = 0;
        core::iter::from_fn(move || {
            if start >= frames {
                return None;
            }
            let on_grid = start != 0 || into == 0;
            let end = if on_grid { start + step } else { lead };
            let range = start..end.min(frames);
            start = range.end;
            Some(GridCell { range, on_grid })
        })
    }

    /// The stretches of [`cells`](Self::cells) for a node that reads its controls at a stretch's
    /// start, joined where the reads would all answer the same.
    ///
    /// With [`ControlInputs::Driven`] these are the cells. With [`ControlInputs::Silent`] nothing
    /// but a cell can move a control, and a write made while a block renders has no frame of its
    /// own, so the block is read once, at its first grid point: the frames before that point are
    /// one stretch, which keeps the earlier target, and the rest of the block is another. A write
    /// made between blocks is taken at the same frame either way; one made during a block is taken
    /// by the next block.
    ///
    /// A node whose values move by themselves, as a tempo that follows the song does, passes
    /// [`ControlInputs::Driven`].
    pub fn reads(
        self,
        first: Frame,
        frames: Samples,
        inputs: ControlInputs,
    ) -> impl Iterator<Item = GridCell> {
        let mut cells = self.cells(first, frames);
        core::iter::from_fn(move || {
            let mut cell = cells.next()?;
            if inputs == ControlInputs::Silent && cell.on_grid {
                cell.range.end = frames.get();
                cells.by_ref().for_each(drop);
            }
            Some(cell)
        })
    }
}

/// Runs a processor over the frames `range` of `input` into `output`, and writes silence to those
/// frames of `output` when the views or the processor refuse them (a width the node's declaration
/// rules out).
///
/// A node calls it once per grid cell, so a refusal leaves one silent cell and never an unwritten
/// sample.
pub fn run_range<F: Float>(
    input: &Planes<'_, F>,
    output: &mut PlanesMut<'_, F>,
    range: Range<usize>,
    process: impl FnOnce(&mut Block<'_, F>) -> Result<(), BlockMismatch>,
) {
    let done = Block::new(input.slice(range.clone()), output.slice_mut(range.clone()))
        .is_ok_and(|mut block| process(&mut block).is_ok());
    if !done {
        output.slice_mut(range).silence();
    }
}
