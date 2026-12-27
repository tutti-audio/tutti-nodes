//! A streamed clip in an offline render loses nothing, whatever its capacity and the graph's
//! blocks: it renders what a clip over memory renders.

use std::num::NonZeroUsize;
use std::sync::Arc;

use tutti_buffers::{AudioBuf, ChannelCount, MaxBlock};
use tutti_dsp_sample::{Crossfade, Direction, Loop, LoopMode, LoopType, ReadRate, SampleLayout};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, RenderMode};
use tutti_nodes_clip::FadeLaw;
use tutti_nodes_clip::tutti_nodes_stream::{Conversion, MemorySource};
use tutti_nodes_clip::{
    Clip, ClipConfig, ClipMap, ClipPitch, ClipSound, StreamCapacity, TransportPublisher,
};
use tutti_tempo::TempoMap;
use tutti_timeline::{LoopRegion, Playback, SecondsPerSecond, Segment, TimeMap, Transport};
use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples, Seconds};

/// The source: long enough for three of the longest blocks at four times its speed.
const LONG: usize = 1_200_000;

fn sound() -> Arc<AudioBuf<f32>> {
    let samples: Vec<f32> = (0..LONG)
        .map(|n| (n % 65_521 + 1) as f32 / 65_536.0)
        .collect();
    Arc::new(AudioBuf::from_mono(SampleRate::HZ_48000, &samples))
}

/// The config read at `speed` source frames a frame.
fn at_speed(mut config: ClipConfig, speed: f64, reverse: bool) -> ClipConfig {
    let segment: Segment<Seconds> = Segment {
        start: Seconds::new(0.0),
        source: Seconds::new(0.0),
        slope: SecondsPerSecond::new(speed).unwrap(),
    };
    config.map = Some(ClipMap::from(TimeMap::new([segment]).unwrap()));
    let direction = if reverse {
        Direction::Reverse
    } else {
        Direction::Forward
    };
    let layout = SampleLayout::new(Samples::new(LONG))
        .unwrap()
        .with_direction(direction)
        .unwrap();
    config.with_layout(layout)
}

/// Three blocks of `block` frames of an offline render of a clip of `config`, and the frames it
/// was short of.
fn render(config: ClipConfig, block: usize) -> (Vec<f32>, Samples) {
    render_blocks(config, block, 3, None)
}

fn render_blocks(
    config: ClipConfig,
    block: usize,
    blocks: usize,
    song: Option<LoopRegion>,
) -> (Vec<f32>, Samples) {
    let playing = Playback::Playing {
        since: Frame::ZERO,
        from: Beat::ZERO,
    };
    let transport = Transport::new(
        TempoMap::constant(Bpm::new(120.0).unwrap()),
        Default::default(),
        SampleRate::HZ_48000,
        Samples::new(block),
    )
    .with_playback(playing)
    .unwrap();
    let transport = match song {
        Some(region) => transport.with_loop(Some(region)).unwrap(),
        None => transport,
    };
    let transport = TransportPublisher::new(transport);
    let (mut clip, controls) = Clip::new(&transport, config).unwrap();
    let max_block = MaxBlock::new(Samples::new(block)).unwrap();
    let render = RenderConfig::new(SampleRate::HZ_48000, max_block, RenderMode::Offline);
    let mut setup = NodeRig::<f32>::prepare(&mut clip, render).unwrap();
    let [port] = setup.declaration().audio_outputs().indices().unwrap();
    let mut out = Vec::new();
    for _ in 0..blocks {
        let at = Frame::new(out.len() as u64);
        let follows = (!out.is_empty()).then_some(at);
        let start = OutputFrame::new(at, Alignment::ZERO, Arrival::ZERO).following(follows);
        setup.run(Samples::new(block), start).unwrap();
        out.extend_from_slice(setup.audio_output(port).plane(0));
    }
    (out, controls.losses().not_loaded)
}

#[track_caller]
fn is_as_loaded(pitch: ClipPitch, block: usize, speed: f64, reverse: bool, lookahead: f64) {
    let audio = sound();
    let capacity = StreamCapacity {
        lookahead: Seconds::new(lookahead),
        max_speed: ReadRate::clamped(speed.max(2.0)),
        ..StreamCapacity::default()
    };
    let shared = Arc::clone(&audio);
    let streamed = ClipSound::streamed(move || {
        Ok::<_, std::io::Error>(MemorySource::new(Arc::clone(&shared)))
    })
    .unwrap()
    .with_capacity(capacity);
    let config = |sound: ClipConfig| at_speed(sound, speed, reverse).with_pitch(pitch);
    let (expected, _) = render(config(ClipConfig::new(audio, Beat::ZERO)), block);
    let (out, not_loaded) = render(config(ClipConfig::new(streamed, Beat::ZERO)), block);
    let case = format!("block {block}, speed {speed}, reverse {reverse}, lookahead {lookahead}");
    assert_eq!(not_loaded, Samples::ZERO, "{case}");
    let differs = out.iter().zip(&expected).position(|(a, b)| a != b);
    assert_eq!(differs, None, "{case}");
    assert!(expected.iter().any(|x| *x != 0.0), "{case}: silent");
}

#[test]
fn blocks_longer_than_the_lookahead_lose_nothing() {
    for block in [512, 65_536, 96_000] {
        for (speed, reverse) in [(1.0, false), (2.0, false), (4.0, true), (1.0, true)] {
            for lookahead in [0.0, 1.0] {
                let pitch = ClipPitch::default();
                is_as_loaded(pitch, block, speed, reverse, lookahead);
            }
        }
    }
}

#[cfg(feature = "fft")]
#[test]
fn a_clip_that_keeps_its_pitch_loses_nothing_over_long_blocks() {
    for block in [512, 96_000] {
        for (speed, reverse) in [(1.0, false), (2.0, false), (4.0, true)] {
            let pitch = ClipPitch::Kept(Default::default());
            is_as_loaded(pitch, block, speed, reverse, 0.0);
        }
    }
}

/// A clip over `audio` and one streamed from `file` render the same at `speed`.
#[track_caller]
fn renders_as(file: Arc<AudioBuf<f32>>, audio: Arc<AudioBuf<f32>>, speed: f64, reverse: bool) {
    let streamed =
        ClipSound::streamed(move || Ok::<_, std::io::Error>(MemorySource::new(Arc::clone(&file))))
            .unwrap();
    let config = |sound: ClipConfig| {
        let direction = if reverse {
            Direction::Reverse
        } else {
            Direction::Forward
        };
        // In the frames of the sound at its own rate.
        let layout = SampleLayout::new(sound.sound.frames())
            .unwrap()
            .with_direction(direction)
            .unwrap();
        at_speed(sound, speed, false).with_layout(layout)
    };
    let (expected, _) = render(config(ClipConfig::new(audio, Beat::ZERO)), 4_096);
    let (out, not_loaded) = render(config(ClipConfig::new(streamed, Beat::ZERO)), 4_096);
    let case = format!("speed {speed}, reverse {reverse}");
    assert_eq!(not_loaded, Samples::ZERO, "{case}");
    let differs = out.iter().zip(&expected).position(|(a, b)| a != b);
    assert_eq!(differs, None, "{case}");
    assert!(expected.iter().any(|x| *x != 0.0), "{case}: silent");
}

/// A source at another rate than the graph's sounds as its audio converted first.
#[test]
fn a_stream_at_another_rate_sounds_as_the_sound_converted_first() {
    let samples: Vec<f32> = (0..200_000)
        .map(|n| (n as f32 * 0.031).sin() * 0.5 + (n as f32 * 0.0007).sin() * 0.25)
        .collect();
    let file = Arc::new(AudioBuf::from_mono(SampleRate::HZ_44100, &samples));
    let empty = AudioBuf::<f32>::new(ChannelCount::MONO, SampleRate::HZ_48000);
    let source = MemorySource::new(Arc::clone(&file));
    let converted = Conversion::<f32, _, _>::new(source, empty)
        .unwrap()
        .run()
        .map_err(|_| "the conversion")
        .unwrap();
    let converted = Arc::new(converted);
    for (speed, reverse) in [(1.0, false), (2.0, false), (1.0, true)] {
        renders_as(Arc::clone(&file), Arc::clone(&converted), speed, reverse);
    }
}

/// Numbers from a seed, the same at every run.
struct Seeded(u64);

impl Seeded {
    fn below(&mut self, below: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % below as u64) as usize
    }
}

/// How a clip of the loop test is made and rendered.
#[derive(Clone, Copy, Debug)]
struct Looping {
    block: usize,
    page: usize,
    lookahead: f64,
    speed: f64,
    reverse: bool,
    kept: bool,
    wraps: Wraps,
}

/// What brings playback back within what is read ahead.
#[derive(Clone, Copy, Debug)]
enum Wraps {
    Sound,
    /// The sound's loop, blended at its wrap over a part of it.
    Blended,
    /// The sound's loop, there and back.
    Alternating,
    /// The song's loop, over a looped sound.
    Song,
}

/// Renders `loops` loops of random places and lengths, from a few frames to many pages, and
/// compares each with a clip over memory.
#[track_caller]
fn loops_render_as_loaded(how: Looping, loops: usize, seed: u64) {
    const BLOCKS: usize = 24;
    // The source frames read ahead, about, and a sound that has room for loops longer than them.
    let ahead = ((how.lookahead * 48_000.0).max(how.block as f64) * how.speed) as usize;
    let frames = 3 * ahead + 60_000;
    let samples: Vec<f32> = (0..frames)
        .map(|n| (n % 65_521 + 1) as f32 / 65_536.0)
        .collect();
    let audio = Arc::new(AudioBuf::from_mono(SampleRate::HZ_48000, &samples));
    let mut seeded = Seeded(seed);
    let mut wrong = Vec::new();
    for _ in 0..loops {
        // Lengths of every order, so that some are under a page or a block and some over, up
        // to past what is read ahead.
        let longest = 2 << seeded.below((2 * ahead).ilog2() as usize);
        let mut length = 2 + seeded.below(longest);
        let mut start = seeded.below(frames - length);
        if matches!(how.wraps, Wraps::Blended) {
            // A blend comes from a loop's length beyond the loop, on either side.
            length = length.min(frames / 4);
            start = length + seeded.below(frames - 3 * length);
        }
        let region = Samples::new(start)..Samples::new(start + length);
        let direction = if how.reverse {
            Direction::Reverse
        } else {
            Direction::Forward
        };
        let looped = Loop::new(region).unwrap();
        let looped = match how.wraps {
            Wraps::Sound | Wraps::Song => looped,
            Wraps::Blended => looped
                .with_crossfade(Crossfade {
                    frames: NonZeroUsize::new(1 + seeded.below(length)).unwrap(),
                    law: FadeLaw::default(),
                })
                .unwrap(),
            Wraps::Alternating => looped.with_type(LoopType::Alternating).unwrap(),
        };
        let layout = SampleLayout::new(Samples::new(frames))
            .unwrap()
            .with_loop(LoopMode::Continuous(looped))
            .unwrap()
            .with_direction(direction)
            .unwrap();
        // Played from a place in the loop, or before it, from which it wraps while rendering.
        let rendered = (BLOCKS * how.block) as f64 * how.speed;
        let short_of_the_end = seeded.below((rendered as usize).min(length + 2_000));
        let from = if how.reverse {
            (frames - start).saturating_sub(short_of_the_end)
        } else {
            (start + length).saturating_sub(short_of_the_end)
        };
        let beat = -(from as f64) / how.speed / 24_000.0;
        let config = |sound: ClipSound| {
            let pitch = if how.kept {
                kept_pitch()
            } else {
                ClipPitch::default()
            };
            at_speed(ClipConfig::new(sound, Beat::new(beat)), how.speed, false)
                .with_layout(layout)
                .with_pitch(pitch)
        };
        let shared = Arc::clone(&audio);
        let streamed = ClipSound::streamed(move || {
            Ok::<_, std::io::Error>(MemorySource::new(Arc::clone(&shared)))
        })
        .unwrap()
        .with_capacity(StreamCapacity {
            page: NonZeroUsize::new(how.page).unwrap(),
            lookahead: Seconds::new(how.lookahead),
            max_speed: ReadRate::clamped(how.speed.max(2.0)),
            ..StreamCapacity::default()
        });
        // A song loop of some blocks, which the render comes round a few times.
        let song = matches!(how.wraps, Wraps::Song).then(|| {
            let beats = (how.block * (1 + seeded.below(8))) as f64 / 24_000.0;
            LoopRegion::new(Beat::ZERO, Beat::new(beats)).expect("a region")
        });
        let loaded = ClipSound::from(Arc::clone(&audio));
        let (expected, _) = render_blocks(config(loaded), how.block, BLOCKS, song);
        let (out, not_loaded) = render_blocks(config(streamed), how.block, BLOCKS, song);
        let lost = out.iter().zip(&expected).filter(|(a, b)| a != b).count();
        if lost > 0 || not_loaded != Samples::ZERO {
            wrong.push((start, length, lost, not_loaded.get()));
        }
        assert!(expected.iter().any(|x| *x != 0.0), "{how:?}: silent");
    }
    assert!(
        wrong.is_empty(),
        "{how:?}: {} of {loops} loops (start, length, frames wrong, counted): {:?}",
        wrong.len(),
        &wrong[..wrong.len().min(6)]
    );
}

#[cfg(feature = "fft")]
fn kept_pitch() -> ClipPitch {
    ClipPitch::Kept(Default::default())
}

#[cfg(not(feature = "fft"))]
fn kept_pitch() -> ClipPitch {
    unreachable!("no case keeps its pitch without `fft`")
}

/// A loop that wraps within what is read ahead has pages at two places of the sound, and loses
/// nothing.
#[test]
fn a_looped_stream_loses_nothing() {
    let base = Looping {
        block: 512,
        page: 8192,
        lookahead: 1.0,
        speed: 2.0,
        reverse: false,
        kept: false,
        wraps: Wraps::Sound,
    };
    let small = Looping {
        page: 1024,
        lookahead: 0.0,
        speed: 4.0,
        ..base
    };
    let tiny = Looping {
        page: 64,
        lookahead: 0.0,
        ..base
    };
    for (seed, how) in (1..).zip([base, small, tiny]) {
        for wraps in [
            Wraps::Sound,
            Wraps::Blended,
            Wraps::Alternating,
            Wraps::Song,
        ] {
            let how = Looping { wraps, ..how };
            loops_render_as_loaded(how, 40, seed);
            let reverse = true;
            loops_render_as_loaded(Looping { reverse, ..how }, 40, seed + 10);
        }
    }
}

#[cfg(feature = "fft")]
#[test]
fn a_looped_stream_that_keeps_its_pitch_loses_nothing() {
    for (seed, page, speed, reverse, wraps) in [
        (21, 1024, 2.0, false, Wraps::Sound),
        (22, 256, 4.0, true, Wraps::Sound),
        (23, 1024, 2.0, false, Wraps::Blended),
        (24, 1024, 2.0, true, Wraps::Song),
    ] {
        let how = Looping {
            block: 512,
            page,
            lookahead: 0.0,
            speed,
            reverse,
            kept: true,
            wraps,
        };
        loops_render_as_loaded(how, 20, seed);
    }
}
