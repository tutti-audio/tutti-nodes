//! What the synthesis nodes share: a generator with no signal input, the grid its cells are read
//! on and its amplitude.

use core::ops::Range;
use tutti_buffers::{Float, PlanesMut};
use tutti_dsp_interpolation::Offset;
use tutti_graph_controls::{Control, Grid, Ports};
use tutti_graph_node::{AudioInputs, AudioOutput, Io, Processor};
use tutti_param::Param;
use tutti_units::Amplitude;

/// The number of samples between two readings of the knobs.
///
/// The nodes read them at every sample that is a multiple of this, counted from the first sample
/// the graph plays.
pub const GRID: usize = 16;

/// The largest amplitude a node plays: a factor of one million, or 120 dB.
///
/// A larger amplitude, stored or reached through a control input, is limited to this. The output of
/// an `f32` graph then stays finite.
pub const MAX_AMPLITUDE: f64 = 1.0e6;

/// Adds an amplitude control input to `ports`: `cell` moved by decibels and kept at or below
/// [`MAX_AMPLITUDE`].
pub(crate) fn amplitude_control(ports: &mut Ports, cell: &Param<Amplitude>) -> Control<Amplitude> {
    Control::declare(
        ports,
        cell.clone(),
        Offset::Decibels,
        Amplitude::MIN..=Amplitude::clamped(MAX_AMPLITUDE),
    )
}

/// A generator with its controls.
pub(crate) trait Generator<F: Float>: Send + 'static {
    /// Reads the cells the generator is aimed at from `frame` of the block, and moves it to them.
    /// With `at_once`, the first call, it arrives at them with no ramp.
    fn aim(&mut self, inputs: &AudioInputs<'_, '_, F>, frame: usize, at_once: bool);

    /// Writes the frames `range` of the call to `out`, which is that long.
    fn render(
        &mut self,
        inputs: &AudioInputs<'_, '_, F>,
        range: Range<usize>,
        out: PlanesMut<'_, F>,
    );
}

/// The processor of a node that is its control inputs and one output over a [`Generator`]. It
/// never reports idle.
pub(crate) struct SourceProcessor<G> {
    generator: G,
    out: AudioOutput,
    first: bool,
}

impl<G> SourceProcessor<G> {
    pub(crate) const fn new(generator: G, out: AudioOutput) -> Self {
        Self {
            generator,
            out,
            first: true,
        }
    }
}

impl<F: Float, G: Generator<F>> Processor<F> for SourceProcessor<G> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first_frame, frames) = (io.output_frame(), io.block_frames());
        let (inputs, mut outputs) = io.audio();
        let mut out = outputs.get_mut(self.out);
        for cell in Grid::new(GRID).cells(first_frame, frames) {
            if cell.on_grid || self.first {
                self.generator.aim(&inputs, cell.range.start, self.first);
                self.first = false;
            }
            let range = cell.range;
            self.generator
                .render(&inputs, range.clone(), out.slice_mut(range));
        }
    }
}
