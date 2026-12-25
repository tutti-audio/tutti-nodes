//! Reading a decoder's integer samples as floats.

use tutti_buffers::{Float, InterleavedMut, Sample};
use tutti_units::Samples;

/// The frames a decoder is asked for at a time where its samples are converted.
pub(crate) const CHUNK: usize = 4096;

/// A scratch buffer of `length` samples.
pub(crate) fn scratch<S: Sample>(length: usize) -> Box<[S]> {
    vec![S::SILENCE; length].into_boxed_slice()
}

/// Fills `out` with what `decode` gives of samples of `S`, converted by full scale.
///
/// `decode` is handed a block of as many channels as `out`, which it refuses if that is not the
/// file's width, and returns how many frames it wrote at the block's start, which it may do
/// along with an error. `scratch` holds [`CHUNK`] frames of the file.
pub(crate) fn converted<S: Sample, F: Float, E>(
    scratch: &mut [S],
    mut out: InterleavedMut<'_, F>,
    mut decode: impl FnMut(InterleavedMut<'_, S>) -> (usize, Result<(), E>),
) -> Result<Samples, E> {
    let channels = out.channels();
    let width = channels.count();
    // As many whole frames of `out`'s width as the scratch holds: none where one frame is wider
    // than it, and the decoder is then handed an empty block of that width to refuse.
    let whole = scratch.len() / width * width;
    let mut total = 0;
    for chunk in out.samples_mut().chunks_mut(whole.max(width).max(1)) {
        // A piece of no more than `whole` samples is whole frames of `out`'s width.
        let Ok(block) = InterleavedMut::new(&mut scratch[..chunk.len().min(whole)], channels)
        else {
            break;
        };
        let (written, result) = decode(block);
        for (out, sample) in chunk[..written * width].iter_mut().zip(&*scratch) {
            *out = sample.convert_to();
        }
        total += written;
        result?;
    }
    Ok(Samples::new(total))
}
