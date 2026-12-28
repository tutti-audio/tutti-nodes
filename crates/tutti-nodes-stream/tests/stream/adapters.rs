//! The sources over files: lossless ones against the samples that were encoded, lossy ones
//! against the same range of a whole read, and what each refuses.

#![cfg(all(
    feature = "aiff",
    feature = "flac",
    feature = "mp3",
    feature = "vorbis",
    feature = "wav"
))]

use std::cell::Cell;
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::rc::Rc;

use tutti_buffers::{
    AudioBuf, ChannelCount, ChannelMap, Float, I24, InterleavedMut, Origin, Planes, Sample,
    SampleFormat, SignalSpec,
};
use tutti_nodes_stream::{
    AiffSource, ClipSource, Conversion, FlacSource, MemorySource, Mp3Source, OpenError,
    VorbisSource, WavSink, WavSource,
};
use tutti_units::{Frame, SampleRate, Samples};

/// Longer than the frames an adapter converts at a time.
const FRAMES: usize = 10_000;

/// Sample `n` of channel `c`: noise of a fixed seed, so no two ranges are alike.
fn noise(n: usize, c: usize) -> f32 {
    let mut x = (n as u32).wrapping_mul(0x9E37_79B9) ^ (c as u32 + 1).wrapping_mul(0x85EB_CA6B);
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 13;
    (x >> 8) as f32 / (1 << 24) as f32 - 0.5
}

/// Stereo audio of the noise, stored as `S`.
fn audio<S: Sample>() -> AudioBuf<S> {
    audio_of(FRAMES)
}

fn audio_of<S: Sample>(frames: usize) -> AudioBuf<S> {
    let samples: Vec<S> = (0..2)
        .flat_map(|c| (0..frames).map(move |n| noise(n, c).convert_to::<S>()))
        .collect();
    AudioBuf::from_planes(
        SampleRate::HZ_48000,
        Planes::new(&samples, ChannelCount::STEREO).unwrap(),
    )
}

/// What a source of `F` reads of [`audio`] stored as `S`, interleaved.
fn expected<S: Sample, F: Float>() -> Vec<F> {
    expected_of::<S, F>(FRAMES)
}

fn expected_of<S: Sample, F: Float>(frames: usize) -> Vec<F> {
    (0..frames)
        .flat_map(|n| (0..2).map(move |c| noise(n, c).convert_to::<S>().convert_to::<F>()))
        .collect()
}

/// The next `frames` frames, and how many there were.
fn take<F: Float, T: ClipSource<F>>(source: &mut T, frames: usize) -> (Vec<F>, usize) {
    let channels = source.spec().channels.channels();
    let mut out = vec![F::ZERO; frames * channels.count()];
    let read = source
        .read(InterleavedMut::new(&mut out, channels).unwrap())
        .unwrap();
    out.truncate(read.get() * channels.count());
    (out, read.get())
}

/// Reads all of `source` in pieces of `piece`, then ranges of it forwards and backwards, and
/// checks each against `whole`.
#[track_caller]
fn reads_exactly<F: Float, T: ClipSource<F>>(mut source: T, whole: &[F], piece: usize) {
    let frames = source.frames().get();
    let width = source.spec().channels.channels().count();
    assert_eq!(whole.len(), frames * width);
    let mut all = Vec::new();
    loop {
        let (got, read) = take(&mut source, piece);
        all.extend(got);
        if read < piece {
            break;
        }
    }
    assert!(all == whole, "read through");
    assert_eq!(source.position(), Frame::new(frames as u64));

    let points = [
        0,
        1,
        575,
        576,
        1_151,
        1_152,
        4_095,
        4_096,
        4_097,
        frames - 1,
        frames,
        frames + 10,
        3,
        5_000,
        2,
    ];
    for at in points {
        source.seek(Frame::new(at as u64)).unwrap();
        assert_eq!(source.position(), Frame::new(at as u64));
        let (got, read) = take(&mut source, 200);
        let want = frames.saturating_sub(at).min(200);
        assert_eq!(read, want, "frames at {at}");
        let range = at.min(frames) * width..(at.min(frames) + want) * width;
        assert!(got == whole[range], "from {at}");
        assert_eq!(source.position(), Frame::new((at + want) as u64));
    }
}

/// Every frame of a source in one read.
fn read_all<F: Float, T: ClipSource<F>>(mut source: T) -> Vec<F> {
    let frames = source.frames().get();
    take(&mut source, frames).0
}

#[test]
fn wav_reads_every_format_exactly() {
    fn one<S: tutti_nodes_stream::tutti_wav::WavSample>() {
        let file = tutti_nodes_stream::tutti_wav::encode(&audio::<S>()).unwrap();
        let source = WavSource::<f32, _>::new(Cursor::new(&file)).unwrap();
        reads_exactly(source, &expected::<S, f32>(), 777);
        let source = WavSource::<f32, _>::new(Cursor::new(&file)).unwrap();
        assert!(read_all(source) == expected::<S, f32>(), "one read");
    }
    one::<u8>();
    one::<i16>();
    one::<I24>();
    one::<i32>();
    one::<f32>();
    let file = tutti_nodes_stream::tutti_wav::encode(&audio::<f64>()).unwrap();
    let source = WavSource::<f64, _>::new(Cursor::new(&file)).unwrap();
    reads_exactly(source, &expected::<f64, f64>(), 777);
    let file = tutti_nodes_stream::tutti_wav::encode(&audio::<I24>()).unwrap();
    let source = WavSource::<f64, _>::new(Cursor::new(&file)).unwrap();
    reads_exactly(source, &expected::<I24, f64>(), 777);
}

#[test]
fn aiff_reads_every_format_exactly() {
    fn one<S: tutti_nodes_stream::tutti_aiff::AiffSample>() {
        let file = tutti_nodes_stream::tutti_aiff::encode(&audio::<S>()).unwrap();
        let source = AiffSource::<f32, _>::new(Cursor::new(&file)).unwrap();
        reads_exactly(source, &expected::<S, f32>(), 777);
    }
    one::<i8>();
    one::<i16>();
    one::<I24>();
    one::<i32>();
    // A float file of `f32` is AIFF-C.
    one::<f32>();
    let file = tutti_nodes_stream::tutti_aiff::encode(&audio::<f64>()).unwrap();
    let source = AiffSource::<f64, _>::new(Cursor::new(&file)).unwrap();
    reads_exactly(source, &expected::<f64, f64>(), 777);
}

#[test]
fn flac_reads_every_depth_exactly() {
    fn one<S: tutti_nodes_stream::tutti_flac::FlacSample>() {
        let file = tutti_nodes_stream::tutti_flac::encode(&audio::<S>()).unwrap();
        let source = FlacSource::new(Cursor::new(&file)).unwrap();
        reads_exactly::<f32, _>(source, &expected::<S, f32>(), 777);
        let source = FlacSource::new(Cursor::new(&file)).unwrap();
        reads_exactly::<f64, _>(source, &expected::<S, f64>(), 5_000);
    }
    one::<i8>();
    one::<i16>();
    one::<I24>();
}

/// The files of the lossy formats: two of MP3, which LAME made, and one of Ogg Vorbis.
const STEREO_MP3: &[u8] = include_bytes!("../data/stereo.mp3");
const VARIABLE_RATE_MP3: &[u8] = include_bytes!("../data/variable_rate.mp3");
const OGG_FLAC: &[u8] = include_bytes!("../data/ogg_i8.ogg");

fn vorbis_file() -> Vec<u8> {
    let quality = tutti_nodes_stream::tutti_vorbis::Quality::MAX;
    tutti_nodes_stream::tutti_vorbis::encode(&audio::<f32>(), quality).unwrap()
}

#[test]
fn a_seek_in_a_lossy_file_reads_what_a_whole_read_does() {
    for file in [STEREO_MP3, VARIABLE_RATE_MP3] {
        let whole = read_all::<f32, _>(Mp3Source::new(Cursor::new(file)).unwrap());
        assert!(whole.iter().any(|&x| x != 0.0));
        reads_exactly(Mp3Source::new(Cursor::new(file)).unwrap(), &whole, 777);
    }
    let file = vorbis_file();
    let whole = read_all::<f32, _>(VorbisSource::new(Cursor::new(&file)).unwrap());
    assert_eq!(whole.len(), FRAMES * 2);
    reads_exactly(VorbisSource::new(Cursor::new(&file)).unwrap(), &whole, 777);
}

/// The decoders of the lossy formats compute in `f32`: a source of `f64` gives the same values,
/// from any place, also between reads of `f32`.
#[test]
fn a_lossy_file_reads_the_same_in_both_floats() {
    fn one<T: ClipSource<f32> + ClipSource<f64>>(open: impl Fn() -> T) {
        let narrow = read_all::<f32, _>(open());
        assert!(narrow.iter().any(|&x| x != 0.0));
        let wide: Vec<f64> = narrow.iter().copied().map(f64::from).collect();
        assert!(read_all::<f64, _>(open()) == wide, "one read");
        // In pieces shorter and longer than what is decoded at a time, then from places forwards
        // and backwards.
        reads_exactly::<f64, _>(open(), &wide, 777);
        reads_exactly::<f64, _>(open(), &wide, 5_000);

        let mut source = open();
        let (first, _) = take::<f64, _>(&mut source, 700);
        let (second, _) = take::<f32, _>(&mut source, 700);
        let (third, _) = take::<f64, _>(&mut source, 700);
        let piece = 700 * ClipSource::<f32>::spec(&source).channels.channels().count();
        assert!(first == wide[..piece]);
        assert!(second == narrow[piece..2 * piece]);
        assert!(third == wide[2 * piece..3 * piece]);
    }
    one(|| Mp3Source::new(Cursor::new(STEREO_MP3)).unwrap());
    one(|| Mp3Source::new(Cursor::new(VARIABLE_RATE_MP3)).unwrap());
    let file = vorbis_file();
    one(|| VorbisSource::new(Cursor::new(&file)).unwrap());
}

#[test]
fn another_reader_of_a_file_reads_the_same() {
    let file = tutti_nodes_stream::tutti_wav::encode(&audio::<i16>()).unwrap();
    let mut first = WavSource::<f32, _>::new(Cursor::new(&file)).unwrap();
    first.seek(Frame::new(100)).unwrap();
    let second = first.with_reader(Cursor::new(&file)).unwrap();
    assert!(read_all(second) == expected::<i16, f32>());

    let file = tutti_nodes_stream::tutti_aiff::encode(&audio::<I24>()).unwrap();
    let first = AiffSource::<f32, _>::new(Cursor::new(&file)).unwrap();
    let second = first.with_reader(Cursor::new(&file)).unwrap();
    assert!(read_all(second) == expected::<I24, f32>());

    let file = tutti_nodes_stream::tutti_flac::encode(&audio::<i16>()).unwrap();
    let first = FlacSource::new(Cursor::new(&file)).unwrap();
    let second = first.with_reader(Cursor::new(&file)).unwrap();
    assert!(read_all::<f32, _>(second) == expected::<i16, f32>());

    let whole = read_all::<f32, _>(Mp3Source::new(Cursor::new(STEREO_MP3)).unwrap());
    let first = Mp3Source::new(Cursor::new(STEREO_MP3)).unwrap();
    assert!(read_all::<f32, _>(first.with_reader(Cursor::new(STEREO_MP3)).unwrap()) == whole);

    let file = vorbis_file();
    let whole = read_all::<f32, _>(VorbisSource::new(Cursor::new(&file)).unwrap());
    let first = VorbisSource::new(Cursor::new(&file)).unwrap();
    assert!(read_all::<f32, _>(first.with_reader(Cursor::new(&file)).unwrap()) == whole);
}

#[test]
fn a_64_bit_float_file_is_refused_as_f32_by_name() {
    let wav = tutti_nodes_stream::tutti_wav::encode(&audio::<f64>()).unwrap();
    let aiff = tutti_nodes_stream::tutti_aiff::encode(&audio::<f64>()).unwrap();
    let refused = WavSource::<f32, _>::new(Cursor::new(&wav)).unwrap_err();
    assert!(
        matches!(
            refused,
            OpenError::Format {
                found: SampleFormat::F64
            }
        ),
        "{refused:?}"
    );
    let refused = AiffSource::<f32, _>::new(Cursor::new(&aiff)).unwrap_err();
    assert!(
        matches!(
            refused,
            OpenError::Format {
                found: SampleFormat::F64
            }
        ),
        "{refused:?}"
    );
}

/// A 32-bit float file is read as `f64` with every value kept, from any place, and by another
/// reader of the file.
#[test]
fn a_32_bit_float_file_reads_widened_as_f64() {
    let want = expected::<f32, f64>();
    let file = tutti_nodes_stream::tutti_wav::encode(&audio::<f32>()).unwrap();
    let open = || WavSource::<f64, _>::new(Cursor::new(&file)).unwrap();
    reads_exactly(open(), &want, 777);
    reads_exactly(open(), &want, 5_000);
    assert!(read_all(open()) == want, "one read");
    assert!(read_all(open().with_reader(Cursor::new(&file)).unwrap()) == want);

    let file = tutti_nodes_stream::tutti_aiff::encode(&audio::<f32>()).unwrap();
    let open = || AiffSource::<f64, _>::new(Cursor::new(&file)).unwrap();
    reads_exactly(open(), &want, 777);
    reads_exactly(open(), &want, 5_000);
    assert!(read_all(open()) == want, "one read");
    assert!(read_all(open().with_reader(Cursor::new(&file)).unwrap()) == want);
}

#[test]
fn a_truncated_file_that_states_no_length_is_refused() {
    fn cut(file: &[u8]) -> Cursor<&[u8]> {
        Cursor::new(&file[..file.len() * 2 / 3])
    }
    let file = tutti_nodes_stream::tutti_wav::encode(&audio::<i16>()).unwrap();
    let refused = WavSource::<f32, _>::new(cut(&file)).unwrap_err();
    assert!(matches!(refused, OpenError::NoLength), "{refused:?}");
    let file = tutti_nodes_stream::tutti_aiff::encode(&audio::<i16>()).unwrap();
    let refused = AiffSource::<f32, _>::new(cut(&file)).unwrap_err();
    assert!(matches!(refused, OpenError::NoLength), "{refused:?}");
    let refused = Mp3Source::new(cut(STEREO_MP3)).unwrap_err();
    assert!(matches!(refused, OpenError::NoLength), "{refused:?}");
    let file = vorbis_file();
    let refused = VorbisSource::new(cut(&file)).unwrap_err();
    assert!(matches!(refused, OpenError::NoLength), "{refused:?}");
}

#[test]
fn a_truncated_flac_file_plays_up_to_the_fault() {
    let file = tutti_nodes_stream::tutti_flac::encode(&audio::<i16>()).unwrap();
    let mut source = FlacSource::new(Cursor::new(&file[..file.len() * 2 / 3])).unwrap();
    assert_eq!(ClipSource::<f32>::frames(&source), Samples::new(FRAMES));
    faults_after_what_it_has("flac", &mut source, &expected::<i16, f32>());
}

/// Reads until `source` fails, and checks that every frame before its position is the file's.
#[track_caller]
fn faults_after_what_it_has<F: Float, T: ClipSource<F>>(name: &str, source: &mut T, whole: &[F]) {
    let width = source.spec().channels.channels().count();
    let mut out = vec![F::ZERO; whole.len()];
    let channels = source.spec().channels.channels();
    source
        .read(InterleavedMut::new(&mut out, channels).unwrap())
        .expect_err(name);
    let read = source.position().get() as usize;
    assert!(
        read > 0 && read < whole.len() / width,
        "{name}: {read} frames"
    );
    assert!(out[..read * width] == whole[..read * width]);
}

/// A reader that fails past `limit` bytes.
struct Failing {
    file: Cursor<Vec<u8>>,
    limit: Rc<Cell<u64>>,
}

impl Read for Failing {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let left = self.limit.get().saturating_sub(self.file.position());
        if left == 0 && !out.is_empty() {
            return Err(io::Error::other("the disk failed"));
        }
        let length = usize::try_from(left).map_or(out.len(), |left| left.min(out.len()));
        self.file.read(&mut out[..length])
    }
}

impl Seek for Failing {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.file.seek(to)
    }
}

/// A read that fails mid-stream keeps the frames before it, and the source reads them again once
/// the reader does.
#[test]
fn a_reader_that_fails_mid_stream_keeps_the_frames_before() {
    fn one<F: Float, T: ClipSource<F>>(
        name: &str,
        file: Vec<u8>,
        whole: &[F],
        open: impl FnOnce(Failing) -> T,
    ) {
        let limit = Rc::new(Cell::new(u64::MAX));
        let half = file.len() as u64 / 2;
        let mut source = open(Failing {
            file: Cursor::new(file),
            limit: Rc::clone(&limit),
        });
        limit.set(half);
        faults_after_what_it_has(name, &mut source, whole);
        limit.set(u64::MAX);
        source.seek(Frame::new(0)).unwrap();
        assert!(read_all(source) == whole);
    }
    let file = tutti_nodes_stream::tutti_wav::encode(&audio::<i32>()).unwrap();
    one("wav i32", file, &expected::<i32, f32>(), |reader| {
        WavSource::<f32, _>::new(reader).unwrap()
    });
    let file = tutti_nodes_stream::tutti_wav::encode(&audio::<f32>()).unwrap();
    one(
        "wav f32 as f64",
        file.clone(),
        &expected::<f32, f64>(),
        |reader| WavSource::<f64, _>::new(reader).unwrap(),
    );
    let file_aiff = tutti_nodes_stream::tutti_aiff::encode(&audio::<f32>()).unwrap();
    one(
        "aiff f32 as f64",
        file_aiff,
        &expected::<f32, f64>(),
        |reader| AiffSource::<f64, _>::new(reader).unwrap(),
    );
    one("wav f32", file, &expected::<f32, f32>(), |reader| {
        WavSource::<f32, _>::new(reader).unwrap()
    });
    let file = tutti_nodes_stream::tutti_aiff::encode(&audio::<I24>()).unwrap();
    one("aiff", file, &expected::<I24, f32>(), |reader| {
        AiffSource::<f32, _>::new(reader).unwrap()
    });
    // Longer than what the FLAC decoder reads at once, so that it has frames before the fault.
    let long = audio_of::<i16>(20 * FRAMES);
    let file = tutti_nodes_stream::tutti_flac::encode(&long).unwrap();
    one::<f32, _>(
        "flac",
        file,
        &expected_of::<i16, f32>(20 * FRAMES),
        |reader| FlacSource::new(reader).unwrap(),
    );
    // Longer than what the Vorbis decoder reads at once, so that it has frames before the fault.
    let quality = tutti_nodes_stream::tutti_vorbis::Quality::MAX;
    let long = audio_of::<f32>(20 * FRAMES);
    let file = tutti_nodes_stream::tutti_vorbis::encode(&long, quality).unwrap();
    let whole = read_all::<f32, _>(VorbisSource::new(Cursor::new(&file)).unwrap());
    let wide: Vec<f64> = whole.iter().copied().map(f64::from).collect();
    one("vorbis f64", file.clone(), &wide, |reader| {
        VorbisSource::new(reader).unwrap()
    });
    one("vorbis", file, &whole, |reader| {
        VorbisSource::new(reader).unwrap()
    });
    // Longer than what the MP3 decoder reads at once: the audio frames of the file, which follow
    // the frame of 417 bytes that states its length, several times over.
    let file = STEREO_MP3[417..].repeat(12);
    let whole = read_all::<f32, _>(Mp3Source::new(Cursor::new(&file)).unwrap());
    let wide: Vec<f64> = whole.iter().copied().map(f64::from).collect();
    one("mp3 f64", file.clone(), &wide, |reader| {
        Mp3Source::new(reader).unwrap()
    });
    one("mp3", file, &whole, |reader| {
        Mp3Source::new(reader).unwrap()
    });
}

/// The copy converted to the session's rate, written to a file and streamed back, is the copy
/// converted into memory, bit for bit.
#[test]
fn a_converted_file_streams_back_what_was_converted() {
    fn one<F: Float + rubato::Sample + tutti_nodes_stream::tutti_wav::WavSample>() {
        let file: AudioBuf<F> = audio::<F>();
        let spec = SignalSpec::new(ChannelMap::STEREO, SampleRate::HZ_96000);
        let memory = Conversion::<F, _, _>::new(
            MemorySource::new(file.clone()),
            AudioBuf::with_spec(spec, Origin::Guessed),
        )
        .unwrap()
        .run()
        .unwrap();
        let sink = WavSink::<F, _>::new(Cursor::new(Vec::new()), spec).unwrap();
        let written = Conversion::<F, _, _>::new(MemorySource::new(file), sink)
            .unwrap()
            .run()
            .unwrap()
            .finish()
            .unwrap()
            .into_inner();
        // EBU Tech 3306: a file that can become RF64 keeps a `JUNK` chunk first, where its
        // `ds64` chunk goes once it passes 4 GiB.
        assert_eq!(&written[12..16], b"JUNK");
        let source = WavSource::<F, _>::new(Cursor::new(written)).unwrap();
        assert_eq!(source.spec(), spec);
        assert_eq!(source.frames(), memory.frames());
        let want: Vec<F> = (0..memory.frames().get())
            .flat_map(|n| (0..2).map(move |c| (n, c)))
            .map(|(n, c)| memory.as_planes().plane(c)[n])
            .collect();
        assert!(read_all(source) == want);
    }
    one::<f32>();
    one::<f64>();
}

#[test]
fn a_view_of_another_width_is_refused_and_nothing_is_read() {
    fn one<T: ClipSource<f32>>(mut source: T) {
        let mut mono = [0.0f32; 16];
        source
            .read(InterleavedMut::mono(&mut mono))
            .expect_err("a stereo file into a mono view");
        assert_eq!(source.position(), Frame::new(0));
        // Wider than the file, and longer than an adapter's own buffer for that width.
        let six = ChannelCount::clamped(6);
        let mut wide = vec![0.0f32; 6 * FRAMES];
        source
            .read(InterleavedMut::new(&mut wide, six).unwrap())
            .expect_err("a stereo file into a view of six channels");
        assert_eq!(source.position(), Frame::new(0));
        // One frame of it is longer than an adapter's own buffer.
        let very = ChannelCount::clamped(10_000);
        let mut frame = vec![0.0f32; 10_000];
        source
            .read(InterleavedMut::new(&mut frame, very).unwrap())
            .expect_err("a stereo file into a view of 10000 channels");
        assert_eq!(source.position(), Frame::new(0));
    }
    let file = tutti_nodes_stream::tutti_wav::encode(&audio::<i16>()).unwrap();
    one(WavSource::<f32, _>::new(Cursor::new(&file)).unwrap());
    let file = tutti_nodes_stream::tutti_aiff::encode(&audio::<i16>()).unwrap();
    one(AiffSource::<f32, _>::new(Cursor::new(&file)).unwrap());
    let file = tutti_nodes_stream::tutti_flac::encode(&audio::<i16>()).unwrap();
    one(FlacSource::new(Cursor::new(&file)).unwrap());
    one(Mp3Source::new(Cursor::new(STEREO_MP3)).unwrap());
    let file = vorbis_file();
    one(VorbisSource::new(Cursor::new(&file)).unwrap());

    // And in `f64`, where the samples are decoded elsewhere first.
    fn wide<T: ClipSource<f64>>(mut source: T) {
        for width in [1, 6, 10_000] {
            let mut out = vec![0.0f64; width * 4];
            let channels = ChannelCount::clamped(width);
            source
                .read(InterleavedMut::new(&mut out, channels).unwrap())
                .expect_err("a stereo file into a view of another width");
            assert_eq!(source.position(), Frame::new(0));
        }
    }
    let float = tutti_nodes_stream::tutti_wav::encode(&audio::<f32>()).unwrap();
    wide(WavSource::<f64, _>::new(Cursor::new(&float)).unwrap());
    let float = tutti_nodes_stream::tutti_aiff::encode(&audio::<f32>()).unwrap();
    wide(AiffSource::<f64, _>::new(Cursor::new(&float)).unwrap());
    wide(Mp3Source::new(Cursor::new(STEREO_MP3)).unwrap());
    wide(VorbisSource::new(Cursor::new(&file)).unwrap());
}

/// The frame of 417 bytes that states the length of `STEREO_MP3`, which its audio frames follow.
const MP3_INFO_FRAME: usize = 417;

/// `file` twice, one after the other.
fn twice(file: &[u8]) -> Vec<u8> {
    [file, file].concat()
}

#[test]
fn a_file_with_a_later_part_is_not_opened() {
    let file = twice(&vorbis_file());
    let opened = VorbisSource::new(Cursor::new(&file));
    assert!(matches!(opened, Err(OpenError::LaterParts)), "{opened:?}");
    for file in [twice(STEREO_MP3), [STEREO_MP3, VARIABLE_RATE_MP3].concat()] {
        let opened = Mp3Source::new(Cursor::new(&file));
        assert!(matches!(opened, Err(OpenError::LaterParts)), "{opened:?}");
    }
    // FLAC in Ogg, whose next stream is a part.
    let file = twice(OGG_FLAC);
    let opened = FlacSource::new(Cursor::new(&file));
    assert!(matches!(opened, Err(OpenError::LaterParts)), "{opened:?}");
    FlacSource::new(Cursor::new(OGG_FLAC)).expect("one stream is a source");
}

/// Two MP3 files of one format with no tag between them are one part to the decoder, and the
/// source reads both.
#[test]
fn mp3_files_joined_without_a_tag_are_one_source() {
    let frames = &STEREO_MP3[MP3_INFO_FRAME..];
    let once = Mp3Source::new(Cursor::new(frames)).unwrap().frames().get();
    let joined = twice(frames);
    let source = Mp3Source::new(Cursor::new(&joined)).unwrap();
    assert_eq!(source.frames().get(), 2 * once);
    assert_eq!(source.position(), Frame::new(0));
    assert_eq!(read_all::<f32, _>(source).len(), 4 * once);
}

#[test]
fn a_read_at_or_past_the_end_writes_none() {
    fn one<F: Float, T: ClipSource<F>>(name: &str, mut source: T) {
        let frames = source.frames().get() as u64;
        for at in [frames, frames + 1, frames + 100_000] {
            source.seek(Frame::new(at)).expect(name);
            assert_eq!(take(&mut source, 64).1, 0, "{name} at {at}");
            assert_eq!(source.position(), Frame::new(at), "{name}");
        }
    }
    let file = tutti_nodes_stream::tutti_wav::encode(&audio::<i16>()).unwrap();
    one("wav", WavSource::<f32, _>::new(Cursor::new(&file)).unwrap());
    let file = tutti_nodes_stream::tutti_aiff::encode(&audio::<i16>()).unwrap();
    one(
        "aiff",
        AiffSource::<f32, _>::new(Cursor::new(&file)).unwrap(),
    );
    let file = tutti_nodes_stream::tutti_flac::encode(&audio::<i16>()).unwrap();
    one::<f32, _>("flac", FlacSource::new(Cursor::new(&file)).unwrap());
    one::<f32, _>("mp3", Mp3Source::new(Cursor::new(STEREO_MP3)).unwrap());
    let file = vorbis_file();
    one::<f32, _>("vorbis", VorbisSource::new(Cursor::new(&file)).unwrap());
    one::<f32, _>("memory", MemorySource::new(audio::<f32>()));
}
