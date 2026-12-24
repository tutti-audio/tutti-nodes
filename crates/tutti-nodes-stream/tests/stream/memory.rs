//! The memory source: frames by position, converted by full scale.

use std::sync::Arc;

use tutti_buffers::{
    AudioBuf, BufferError, ChannelCount, ChannelMap, Interleaved, InterleavedMut, SignalSpec,
};
use tutti_nodes_stream::{ClipSource, MemorySource};
use tutti_units::{Frame, Samples};

use crate::support::rate;

/// Five stereo frames: frame `n` is `n` on the left and `-n` on the right.
fn ramp() -> Arc<AudioBuf<f64>> {
    let frames: Vec<f64> = (0..5).flat_map(|n| [f64::from(n), -f64::from(n)]).collect();
    let view = Interleaved::new(&frames, ChannelCount::STEREO).expect("whole frames");
    Arc::new(AudioBuf::from_interleaved(rate(44_100), view))
}

#[test]
fn reads_give_the_frames_at_the_position() {
    let mut source = MemorySource::new(ramp());
    let source: &mut dyn ClipSource<f64, Error = BufferError> = &mut source;
    assert_eq!(
        source.spec(),
        SignalSpec::new(ChannelMap::STEREO, rate(44_100))
    );
    assert_eq!(source.frames(), Samples::new(5));
    // (seek, frames asked, frames read, the first frame read)
    for (at, asked, read, first) in [
        (0, 2, 2, 0.0),
        (3, 4, 2, 3.0),
        (1, 1, 1, 1.0),
        (4, 8, 1, 4.0),
    ] {
        source.seek(Frame::new(at)).expect("memory seeks");
        let mut out = vec![9.0; asked * 2];
        let view = InterleavedMut::new(&mut out, ChannelCount::STEREO).expect("whole frames");
        assert_eq!(source.read(view).expect("memory reads"), Samples::new(read));
        assert_eq!(source.position(), Frame::new(at + read as u64));
        for n in 0..read {
            let value = first + n as f64;
            assert_eq!(out[2 * n..2 * n + 2], [value, -value], "seek {at}");
        }
        assert!(out[2 * read..].iter().all(|&x| x == 9.0), "past the read");
    }
    // Reads follow each other, and at or past the end write nothing.
    source.seek(Frame::new(2)).expect("memory seeks");
    let mut out = [0.0; 4];
    for first in [2.0, 4.0] {
        let view = InterleavedMut::new(&mut out, ChannelCount::STEREO).expect("whole frames");
        source.read(view).expect("memory reads");
        assert_eq!(out[0], first);
    }
    for at in [5, 6, u64::MAX] {
        source.seek(Frame::new(at)).expect("memory seeks");
        let view = InterleavedMut::new(&mut out, ChannelCount::STEREO).expect("whole frames");
        assert_eq!(source.read(view).expect("memory reads"), Samples::ZERO);
        assert_eq!(source.position(), Frame::new(at));
    }
}

#[test]
fn integers_read_by_full_scale() {
    let audio = AudioBuf::from_mono(rate(48_000), &[i16::MIN, -16_384, 0, 8_192]);
    let mut out = [0.0f32; 4];
    MemorySource::new(audio)
        .read(InterleavedMut::mono(&mut out))
        .expect("memory reads");
    assert_eq!(out, [-1.0, -0.5, 0.0, 0.25]);
}

#[test]
fn another_width_is_refused_and_moves_nothing() {
    let mut source = MemorySource::new(ramp());
    let mut out = [9.0f64; 2];
    let error = source
        .read(InterleavedMut::mono(&mut out))
        .expect_err("mono view");
    assert_eq!(
        error,
        BufferError::WidthMismatch {
            src: ChannelCount::STEREO,
            dst: ChannelCount::MONO
        }
    );
    assert_eq!(out, [9.0; 2]);
    assert_eq!(ClipSource::<f64>::position(&source), Frame::new(0));
}
