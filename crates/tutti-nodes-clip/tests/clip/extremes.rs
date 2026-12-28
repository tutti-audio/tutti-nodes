//! Configs with numbers as far out as a saved file can give them. A clip takes or refuses each,
//! and one it takes renders: nothing overflows on the audio thread, and where the numbers put the
//! sound out of reach it is silent.

use std::sync::Arc;

use tutti_buffers::{AudioBuf, MaxBlock};
use tutti_dsp_interpolation::Law;
use tutti_dsp_sample::{Direction, Loop, LoopMode, SampleLayout};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, RenderMode};
use tutti_nodes_clip::{
    Clip, ClipConfig, ClipFade, ClipMap, ClipPitch, ClipSound, StreamCapacity, TransportPublisher,
};
use tutti_nodes_stream::MemorySource;
use tutti_timeline::{SecondsPerBeat, SecondsPerSecond, Segment, TimeMap, Transport};
use tutti_units::{Beat, BeatDuration, Frame, SampleRate, Samples, Seconds};

use crate::clip_test_setup::{looped, playing, stopped};

const BLOCK: usize = 512;
const FRAMES: usize = 4_800;

fn audio() -> Arc<AudioBuf<f32>> {
    Arc::new(AudioBuf::from_mono(SampleRate::HZ_48000, &[0.5; FRAMES]))
}

fn sounds() -> [(&'static str, ClipSound); 2] {
    let shared = audio();
    let streamed = ClipSound::streamed(move || {
        Ok::<_, std::convert::Infallible>(MemorySource::new(Arc::clone(&shared)))
    })
    .unwrap_or_else(|never| match never {})
    .with_capacity(StreamCapacity {
        cues: 2,
        ..StreamCapacity::default()
    });
    [("loaded", audio().into()), ("streamed", streamed)]
}

const FAR_OUT: [f64; 10] = [
    1e9,
    // The beat at 120 BPM and 48 kHz whose frame is the last an `i64` counts.
    i64::MAX as f64 / 24_000.0,
    // The one before it, whose frame an `i64` does count.
    (i64::MAX as f64 / 24_000.0).next_down(),
    1e15,
    4e18,
    1e19,
    1e30,
    1e300,
    f64::MAX / 4.0,
    f64::MAX,
];

fn seconds_map(start: f64, source: f64, slope: f64) -> Option<ClipMap> {
    let segment: Segment<Seconds> = Segment {
        start: Seconds::new(start),
        source: Seconds::new(source),
        slope: SecondsPerSecond::new(slope)?,
    };
    let first = Segment {
        start: Seconds::ZERO,
        source: Seconds::ZERO,
        slope: SecondsPerSecond::new(slope)?,
    };
    let segments = if start > 0.0 {
        vec![first, segment]
    } else {
        vec![segment]
    };
    TimeMap::new(segments).ok().map(ClipMap::from)
}

fn beats_map(start: f64, source: f64, slope: f64) -> Option<ClipMap> {
    let segment: Segment<Beat> = Segment {
        start: BeatDuration::new(start),
        source: Seconds::new(source),
        slope: SecondsPerBeat::new(slope)?,
    };
    let first = Segment {
        start: BeatDuration::new(0.0),
        source: Seconds::ZERO,
        slope: SecondsPerBeat::new(slope)?,
    };
    let segments = if start > 0.0 {
        vec![first, segment]
    } else {
        vec![segment]
    };
    TimeMap::new(segments).ok().map(ClipMap::from)
}

/// The whole sound, the sound looped, and the sound backward.
fn layouts() -> [Option<SampleLayout>; 3] {
    let whole = SampleLayout::new(Samples::new(FRAMES)).unwrap();
    let looped = whole
        .with_loop(LoopMode::Continuous(
            Loop::new(Samples::new(100)..Samples::new(900)).unwrap(),
        ))
        .unwrap();
    let backward = whole.with_direction(Direction::Reverse).unwrap();
    [None, Some(looped), Some(backward)]
}

/// Each config, and whether it puts the sound where the first 1024 frames of the song cannot
/// reach it.
fn configs() -> Vec<(String, ClipConfig, bool)> {
    let new = |start: f64| ClipConfig::new(Beat::new(start));
    let mut configs = Vec::new();
    for far in FAR_OUT {
        configs.push((format!("start -{far:e}"), new(-far), true));
        configs.push((format!("start {far:e}"), new(far), true));
        let cues = [Beat::new(-far), Beat::new(far)];
        configs.push((format!("cues {far:e}"), new(0.0).with_cues(cues), false));
        configs.push((
            format!("start -{far:e}, length {far:e}"),
            new(-far).with_length(BeatDuration::new(far)),
            false,
        ));
        configs.push((
            format!("start -{far:e}, length 1"),
            new(-far).with_length(BeatDuration::new(1.0)),
            true,
        ));
        configs.push((
            format!("length {far:e}"),
            new(0.0).with_length(BeatDuration::new(far)),
            false,
        ));
        let fade = ClipFade::new(Seconds::new(far), Law::Linear);
        configs.push((
            format!("fades {far:e}"),
            new(0.0)
                .with_length(BeatDuration::new(far))
                .with_fade_in(fade)
                .with_fade_out(fade),
            false,
        ));
        for (name, map) in [
            ("source", seconds_map(0.0, far, 1.0)),
            ("negative source", seconds_map(0.0, -far, 1.0)),
            ("segment start", seconds_map(far, 0.0, 1.0)),
            ("later source", seconds_map(0.001, far, 1.0)),
            ("later negative source", seconds_map(0.001, -far, 1.0)),
            ("reverse from far", seconds_map(0.0, far, -1.0)),
            ("beats source", beats_map(0.0, far, 0.5)),
            ("beats negative source", beats_map(0.0, -far, 0.5)),
            ("beats segment start", beats_map(far, 0.0, 0.5)),
            ("beats later source", beats_map(0.001, far, 0.5)),
        ] {
            let Some(map) = map else { continue };
            configs.push((
                format!("map {name} {far:e}"),
                new(0.0).with_map(map.clone()),
                false,
            ));
            // Just after the song's start, so that a later segment is counted from a frame past 0.
            let late = new(0.01).with_map(map.clone());
            configs.push((format!("start 0.01, map {name} {far:e}"), late, false));
            let early = new(-far).with_map(map);
            configs.push((format!("start -{far:e}, map {name}"), early, false));
        }
    }
    configs
}

fn transports() -> [(&'static str, Transport); 3] {
    [
        ("playing", playing(0, 0.0)),
        ("looped", looped(playing(0, 0.0), 0.0, 0.03)),
        ("stopped", stopped(0.0)),
    ]
}

/// Renders four blocks of a clip made with `first`, which is given `config` after one of them, and
/// returns what was heard. `None` where either is refused.
fn render(
    sound: &ClipSound,
    first: &ClipConfig,
    config: &ClipConfig,
    transport: Transport,
    mode: RenderMode,
) -> Option<Vec<f32>> {
    let transport = TransportPublisher::new(transport);
    let (mut clip, controls): (Clip, _) =
        Clip::new(&transport, sound.clone(), first.clone()).ok()?;
    let max_block = MaxBlock::new(Samples::new(BLOCK)).unwrap();
    let render = RenderConfig::new(SampleRate::HZ_48000, max_block, mode);
    let mut rig = NodeRig::<f32>::prepare(&mut clip, render).ok()?;
    let [port] = rig.declaration().audio_outputs().indices().unwrap();
    let mut out: Vec<f32> = Vec::new();
    for block in 0..4 {
        if block == 1 && first != config {
            controls.set(config.clone()).ok()?;
        }
        let at = Frame::new(out.len() as u64);
        let follows = (!out.is_empty()).then_some(at);
        let start = OutputFrame::new(at, Alignment::ZERO, Arrival::ZERO).following(follows);
        rig.run(Samples::new(BLOCK), start).unwrap();
        // The rig catches a panic of the node and silences it, as a graph does.
        assert_eq!(rig.panic_message(), None, "{config:?}");
        out.extend_from_slice(rig.audio_output(port).plane(0));
    }
    Some(out)
}

fn render_every_config(pitch: ClipPitch) {
    let (mut taken, mut refused) = (0, 0);
    let plain = ClipConfig::new(Beat::ZERO).with_pitch(pitch);
    for (name, config, is_out_of_reach) in configs() {
        for (layout_index, layout) in layouts().into_iter().enumerate() {
            let mut config = config.clone().with_pitch(pitch);
            config.layout = layout;
            for (kind, sound) in sounds() {
                for (state, transport) in transports() {
                    for mode in [RenderMode::Offline, RenderMode::Realtime] {
                        for (how, first) in [("made", &config), ("set", &plain)] {
                            let case = format!(
                                "{name}, layout {layout_index}, {kind}, {state}, {mode:?}, {how}"
                            );
                            let transport = transport.clone();
                            let Some(out) = render(&sound, first, &config, transport, mode) else {
                                refused += 1;
                                continue;
                            };
                            taken += 1;
                            assert!(out.iter().all(|x| x.is_finite()), "{case}");
                            // A clip that was set plays `plain` until then, and a loop never ends.
                            let never_ends =
                                layout_index == 1 && !config.start.get().is_sign_positive();
                            if how == "made"
                                && (is_out_of_reach && !never_ends || state == "stopped")
                            {
                                assert!(out.iter().all(|x| *x == 0.0), "{case}: heard");
                            }
                        }
                    }
                }
            }
        }
    }
    assert!(taken > 5_000, "{taken} taken and {refused} refused");
}

#[test]
fn a_clip_far_out_renders() {
    render_every_config(ClipPitch::default());
}

#[cfg(feature = "fft")]
#[test]
fn a_clip_far_out_that_keeps_its_pitch_renders() {
    render_every_config(ClipPitch::Kept(Default::default()));
}
