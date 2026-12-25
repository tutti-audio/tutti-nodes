//! The grid at analytic points: its points are multiples of the step, whatever the block.

use tutti_nodes_control::{ControlInputs, Grid};
use tutti_units::{Frame, Samples};

fn starts(first: u64, frames: usize) -> Vec<u64> {
    Grid::new(16)
        .cells(Frame::new(first), Samples::new(frames))
        .filter(|cell| cell.on_grid)
        .map(|cell| first + cell.range.start as u64)
        .collect()
}

#[test]
fn the_points_are_the_multiples_of_the_step_however_the_stream_is_cut() {
    let whole = starts(0, 100);
    let cut: Vec<u64> = [(0, 7), (7, 40), (47, 1), (48, 52)]
        .into_iter()
        .flat_map(|(first, frames)| starts(first, frames))
        .collect();
    assert_eq!(whole, [0, 16, 32, 48, 64, 80, 96]);
    assert_eq!(cut, whole);
}

#[test]
fn the_cells_tile_the_block() {
    let cells: Vec<_> = Grid::new(16)
        .cells(Frame::new(5), Samples::new(40))
        .map(|cell| cell.range)
        .collect();
    assert_eq!(cells, [0..11, 11..27, 27..40]);
}

fn read(first: u64, frames: usize, inputs: ControlInputs) -> Vec<(std::ops::Range<usize>, bool)> {
    Grid::new(16)
        .reads(Frame::new(first), Samples::new(frames), inputs)
        .map(|cell| (cell.range, cell.on_grid))
        .collect()
}

#[test]
fn a_block_with_silent_control_inputs_is_read_once_at_its_first_point() {
    let silent = ControlInputs::Silent;
    assert_eq!(read(5, 40, silent), [(0..11, false), (11..40, true)]);
    assert_eq!(read(32, 40, silent), [(0..40, true)]);
    assert_eq!(read(5, 11, silent), [(0..11, false)]);
    assert_eq!(read(32, 7, silent), [(0..7, true)]);
}

#[test]
fn a_block_with_a_driven_control_input_is_read_at_every_point() {
    let cells: Vec<_> = Grid::new(16)
        .cells(Frame::new(5), Samples::new(40))
        .map(|cell| (cell.range, cell.on_grid))
        .collect();
    assert_eq!(read(5, 40, ControlInputs::Driven), cells);
}
