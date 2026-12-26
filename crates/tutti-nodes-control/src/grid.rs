//! The frames at which a node reads its controls.

use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, Float, Planes, PlanesMut};
use tutti_units::{Frame, Samples};

/// Tells a node on which frames to read its controls: every `step` frames of the whole stream.
///
/// Use it when a new value is costly to apply, so that reading every frame is too much. A *frame*
/// is one sample of every channel. The points are counted from the first frame the graph plays, not
/// from the start of each block. So the output is the same however the stream is cut into blocks.
///
/// # Examples
///
/// A block of 30 frames that starts on frame 10, read every 16 frames:
///
/// ```
/// use tutti_nodes_control::Grid;
/// use tutti_units::{Frame, Samples};
///
/// let cells: Vec<_> = Grid::new(16).cells(Frame::new(10), Samples::new(30)).collect();
/// // Frames 10 to 15 come before the next point: keep the value read in the last block.
/// assert_eq!((cells[0].range.clone(), cells[0].on_grid), (0..6, false));
/// // Frame 16 is a point, and so is frame 32.
/// assert_eq!((cells[1].range.clone(), cells[1].on_grid), (6..22, true));
/// assert_eq!((cells[2].range.clone(), cells[2].on_grid), (22..30, true));
/// ```
///
/// In a processor, `first` is `io.output_frame()` and `frames` is `io.block_frames()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grid {
    step: usize,
}

/// A stretch of a block that uses one reading of the controls.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GridCell {
    /// The frames of the block the stretch covers, counted from the block's first.
    pub range: Range<usize>,
    /// Whether the stretch starts on a point of the grid, so the node reads at `range.start`.
    pub on_grid: bool,
}

/// Whether any control input of a node has a signal, which changes how often it reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ControlInputs {
    /// Every control input is silent, so only a knob can move a control.
    Silent,
    /// A control input has a signal, which may move on every frame.
    Driven,
}

impl Grid {
    /// Creates a grid with a point every `step` frames. A `step` of 0 is taken as 1.
    ///
    /// ```
    /// use tutti_nodes_control::Grid;
    ///
    /// assert_eq!(Grid::new(0), Grid::new(1));
    /// ```
    #[must_use]
    pub const fn new(step: usize) -> Self {
        Self {
            step: if step == 0 { 1 } else { step },
        }
    }

    /// Returns the stretches of a block of `frames` frames whose first frame is `first`, in order.
    ///
    /// See [`Grid`] for an example.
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

    /// Returns the stretches of a block for a node that reads its controls, joined where it can.
    ///
    /// With [`ControlInputs::Driven`] these are the stretches of [`cells`](Self::cells). With
    /// [`ControlInputs::Silent`] only a knob can move, so the block is read once, at its first
    /// point.
    ///
    /// So a knob stored between two blocks is heard at the next point. A knob stored while a block
    /// is computed is heard from the next block.
    ///
    /// A node whose values move on their own, as with a changing tempo, passes `Driven`.
    ///
    /// # Examples
    ///
    /// The same 40 frames with silent and with driven inputs:
    ///
    /// ```
    /// use tutti_nodes_control::{ControlInputs, Grid};
    /// use tutti_units::{Frame, Samples};
    ///
    /// let read = |inputs| {
    ///     let cells = Grid::new(16).reads(Frame::new(10), Samples::new(40), inputs);
    ///     cells.map(|cell| cell.range).collect::<Vec<_>>()
    /// };
    /// assert_eq!(read(ControlInputs::Silent), [0..6, 6..40]);
    /// assert_eq!(read(ControlInputs::Driven), [0..6, 6..22, 22..38, 38..40]);
    /// ```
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

/// Processes one stretch of a block, and writes silence there if the processing fails.
///
/// `process` gets the frames `range` of `input` and `output` as one [`Block`]. A node calls this
/// once for each [`GridCell`], so that no output sample is left unwritten.
///
/// Silence is written when the two views do not fit together or `process` returns an error.
///
/// # Panics
///
/// Panics if `range` is not inside `input` and `output`.
///
/// # Examples
///
/// Copy the middle of a block, then fail on the same stretch:
///
/// ```
/// use tutti_buffers::{BlockMismatch, ChannelCount, Planes, PlanesMut};
/// use tutti_nodes_control::run_range;
///
/// let input = [1.0f32; 4];
/// let mut samples = [9.0f32; 4];
/// let input = Planes::new(&input, ChannelCount::MONO)?;
/// let mut output = PlanesMut::new(&mut samples, ChannelCount::MONO)?;
///
/// run_range(&input, &mut output, 1..3, |block| {
///     let (from, mut to) = block.split();
///     to.plane_mut(0).copy_from_slice(from.plane(0));
///     Ok(())
/// });
/// assert_eq!(output.plane_mut(0), [9.0, 1.0, 1.0, 9.0]);
///
/// let refused = BlockMismatch::Output { expected: ChannelCount::MONO, found: ChannelCount::STEREO };
/// run_range(&input, &mut output, 1..3, |_| Err(refused));
/// assert_eq!(output.plane_mut(0), [9.0, 0.0, 0.0, 9.0]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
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
