//! Reading a decoder's samples as floats of either width.

#[cfg(any(feature = "mp3", feature = "vorbis"))]
use tutti_buffers::FloatWidth;
use tutti_buffers::{Float, InterleavedMut, Sample};
#[cfg(any(feature = "mp3", feature = "vorbis"))]
use tutti_units::Frame;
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

/// Fills `out` from a decoder of `f32` samples.
///
/// Where `F` is `f32` the decoder writes into `out` itself. Where it is `f64` it writes into
/// `scratch`, which is made at the first such read, for a file of `file_channels`.
#[cfg(any(feature = "mp3", feature = "vorbis"))]
pub(crate) fn read_f32_decoder<F: Float, D, E>(
    decoder: &mut D,
    scratch_f32: &mut Box<[f32]>,
    file_channels: usize,
    mut out: InterleavedMut<'_, F>,
    position: fn(&D) -> Frame,
    decode: fn(&mut D, InterleavedMut<'_, f32>) -> Result<Samples, E>,
) -> Result<Samples, E> {
    if F::WIDTH == FloatWidth::F32 {
        let channels = out.channels();
        // The `Float` of this width is `f32`: the slice is cast to its own type.
        let samples: &mut [f32] = bytemuck::cast_slice_mut(out.samples_mut());
        let Ok(block) = InterleavedMut::new(samples, channels) else {
            unreachable!("a view's samples are whole frames of its channels");
        };
        return decode(decoder, block);
    }
    if scratch_f32.is_empty() {
        *scratch_f32 = scratch(CHUNK * file_channels);
    }
    converted(scratch_f32, out, |block| {
        let start = position(decoder).get();
        let result = decode(decoder, block);
        // At most the block's frames, also with an error.
        let written = (position(decoder).get() - start) as usize;
        (written, result.map(drop))
    })
}

#[cfg(all(test, any(feature = "mp3", feature = "vorbis")))]
mod tests {
    use super::*;

    /// A decoder that has given nothing yet, and notes where it was asked to write.
    #[derive(Default)]
    struct Noting {
        position: u64,
        written_at: usize,
    }

    fn position(decoder: &Noting) -> Frame {
        Frame::new(decoder.position)
    }

    fn decode(decoder: &mut Noting, mut out: InterleavedMut<'_, f32>) -> Result<Samples, ()> {
        let frames = out.samples_mut().len() as u64;
        decoder.written_at = out.samples_mut().as_ptr() as usize;
        decoder.position += frames;
        Ok(Samples::saturating_from(frames))
    }

    /// An `f32` read goes to the caller's own buffer and makes no other.
    #[test]
    fn only_an_f64_read_has_a_buffer_between() {
        let (mut decoder, mut scratch) = (Noting::default(), Box::default());
        let mut narrow = [0.0f32; 8];
        let out = InterleavedMut::mono(&mut narrow);
        read_f32_decoder(&mut decoder, &mut scratch, 1, out, position, decode).unwrap();
        assert_eq!(decoder.written_at, narrow.as_ptr() as usize);
        assert!(scratch.is_empty());

        let mut wide = [0.0f64; 8];
        let out = InterleavedMut::mono(&mut wide);
        read_f32_decoder(&mut decoder, &mut scratch, 1, out, position, decode).unwrap();
        assert_eq!(decoder.written_at, scratch.as_ptr() as usize);
        assert_eq!(scratch.len(), CHUNK);
    }
}
