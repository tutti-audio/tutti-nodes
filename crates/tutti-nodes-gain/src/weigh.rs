//! The weighted sum every node of the crate writes: each output sample is the sum over the inputs
//! of the input sample times that input's gain at the frame.

use core::ops::Range;
use tutti_buffers::{Float, Planes, PlanesMut};
use tutti_dsp_interpolation::RampBlock;

/// How many frames pass between two looks at a control: 16, a third of a millisecond at 48 kHz.
///
/// It is also the length of the glide to a new gain, except in a [`Fade`](crate::Fade), whose
/// length you choose. A *frame* is one sample of every channel. See
/// [Changing a control](crate#changing-a-control).
pub const GRID: usize = 16;

/// Writes +0.0 to the frames `range` of every channel of `output`, the start of a sum.
pub(crate) fn clear<F: Float>(output: &mut PlanesMut<'_, F>, range: Range<usize>) {
    output.slice_mut(range).silence();
}

/// Adds `input` times `gain` to the frames `range` of `output`, channel by channel: frame `f` of
/// `range` takes the gain at frame `f - range.start` of `gain`. A channel `input` lacks adds
/// nothing.
///
/// The gain is a constant multiply once the ramp has arrived, and a read per frame while it moves.
pub(crate) fn accumulate<F: Float>(
    output: &mut PlanesMut<'_, F>,
    input: &Planes<'_, F>,
    range: Range<usize>,
    gain: &RampBlock<f64>,
) {
    let moving = gain.blended().get();
    let steady = F::from_design(gain.target());
    for channel in 0..output.channels().count() {
        let Some(source) = input.get_plane(channel) else {
            continue;
        };
        let (source, sink) = (
            &source[range.clone()],
            &mut output.plane_mut(channel)[range.clone()],
        );
        let ramped = moving.min(sink.len());
        let (sink_ramped, sink_steady) = sink.split_at_mut(ramped);
        let (source_ramped, source_steady) = source.split_at(ramped);
        for (frame, (sink, &sample)) in sink_ramped.iter_mut().zip(source_ramped).enumerate() {
            *sink += sample * F::from_design(gain.value_at(frame));
        }
        for (sink, &sample) in sink_steady.iter_mut().zip(source_steady) {
            *sink += sample * steady;
        }
    }
}
