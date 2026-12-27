//! A streamed clip in an offline render loses nothing, whatever its capacity and the graph's
//! blocks: it renders what a clip over memory renders.

use std::sync::Arc;

use tutti_buffers::{AudioBuf, ChannelCount, MaxBlock};
use tutti_dsp_sample::{Direction, ReadRate, SampleLayout};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, RenderMode};
use tutti_nodes_clip::tutti_nodes_stream::{Conversion, MemorySource};
use tutti_nodes_clip::{
    Clip, ClipConfig, ClipMap, ClipPitch, ClipSound, StreamCapacity, TransportPublisher,
};
use tutti_tempo::TempoMap;
use tutti_timeline::{Playback, SecondsPerSecond, Segment, TimeMap, Transport};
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
    let transport = TransportPublisher::new(transport);
    let (mut clip, controls) = Clip::new(&transport, config).unwrap();
    let max_block = MaxBlock::new(Samples::new(block)).unwrap();
    let render = RenderConfig::new(SampleRate::HZ_48000, max_block, RenderMode::Offline);
    let mut rig = NodeRig::<f32>::prepare(&mut clip, render).unwrap();
    let [port] = rig.declaration().audio_outputs().indices().unwrap();
    let mut out = Vec::new();
    for _ in 0..3 {
        let at = Frame::new(out.len() as u64);
        let follows = (!out.is_empty()).then_some(at);
        let start = OutputFrame::new(at, Alignment::ZERO, Arrival::ZERO).following(follows);
        rig.run(Samples::new(block), start).unwrap();
        out.extend_from_slice(rig.audio_output(port).plane(0));
    }
    (out, controls.losses().starved)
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
    let (out, starved) = render(config(ClipConfig::new(streamed, Beat::ZERO)), block);
    let case = format!("block {block}, speed {speed}, reverse {reverse}, lookahead {lookahead}");
    assert_eq!(starved, Samples::ZERO, "{case}");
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
    let (out, starved) = render(config(ClipConfig::new(streamed, Beat::ZERO)), 4_096);
    let case = format!("speed {speed}, reverse {reverse}");
    assert_eq!(starved, Samples::ZERO, "{case}");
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
