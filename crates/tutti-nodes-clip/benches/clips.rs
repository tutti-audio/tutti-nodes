//! The cost of one block of 100 playing clips, stereo, at speed 2: cubic and sinc; and of 64-frame
//! blocks of 100 clips through a warp map with a marker every 64 frames.

use arc_lend::Publisher;
use criterion::{Criterion, criterion_group, criterion_main};
use std::hint::black_box;
use std::sync::Arc;
use tutti_buffers::{AudioBuf, ChannelCount, ChannelMap, Planes};
use tutti_dsp_sample::{Loop, LoopMode, SampleLayout};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
use tutti_nodes_clip::{Clip, ClipAudio, ClipInterpolation, ClipMap, ClipValue};
use tutti_tempo::TempoMap;
use tutti_timeline::{Playback, SecondsPerSecond, Segment, TimeMap, Transport};
use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples, Seconds};

const CLIPS: usize = 100;
const FILE: usize = 48_000;

fn map(segments: usize, frames_each: f64, speed: impl Fn(usize) -> f64) -> ClipMap {
    let mut source = 0.0;
    let built: Vec<_> = (0..segments)
        .map(|i| {
            let segment = Segment {
                start: Seconds::new(i as f64 * frames_each / 48_000.0),
                source: Seconds::new(source),
                slope: SecondsPerSecond::new(speed(i)).expect("a speed"),
            };
            source += speed(i) * frames_each / 48_000.0;
            segment
        })
        .collect();
    TimeMap::<Seconds>::new(built).expect("a map").into()
}

/// `CLIPS` clips of one looped take playing from frame 0.
fn clips(map: ClipMap, interpolation: ClipInterpolation) -> Vec<NodeRig<f32>> {
    let samples: Vec<f32> = (0..2 * FILE).map(|n| (n as f32 * 0.01).sin()).collect();
    let take = Arc::new(AudioBuf::from_planes(
        SampleRate::HZ_48000,
        Planes::new(&samples, ChannelCount::STEREO).expect("planes"),
    ));
    let looped = Loop::new(Samples::ZERO..Samples::new(FILE)).expect("a loop");
    let layout = SampleLayout::new(take.frames())
        .and_then(|layout| layout.with_loop(LoopMode::Continuous(looped)))
        .expect("a layout");
    let transport = Transport::new(
        TempoMap::constant(Bpm::new(120.0).expect("a tempo")),
        Default::default(),
        SampleRate::HZ_48000,
        Samples::new(512),
    )
    .with_playback(Playback::Playing {
        since: Frame::ZERO,
        from: Beat::ZERO,
    })
    .expect("a beat");
    let transport = Publisher::new(transport);
    (0..CLIPS)
        .map(|_| {
            let config = RenderConfig::default();
            let (mut node, mut handle) = Clip::<f32>::new(&config, ChannelMap::STEREO, &transport);
            let value = ClipValue::new(ClipAudio::Float(take.clone()), layout, Beat::ZERO)
                .with_map(map.clone())
                .with_interpolation(interpolation);
            handle.set(value).expect("a clip");
            NodeRig::prepare(&mut node, config).expect("a node")
        })
        .collect()
}

/// Renders one block of `frames` frames of every clip, the output frames going round `round`.
fn bench(c: &mut Criterion, name: &str, mut clips: Vec<NodeRig<f32>>, frames: usize, round: u64) {
    let mut at = 0;
    c.bench_function(name, |b| {
        b.iter(|| {
            let start = Frame::new(at);
            let output = OutputFrame::new(start, Alignment::ZERO, Arrival::ZERO)
                .following((at > 0).then_some(start));
            for clip in &mut clips {
                clip.run(Samples::new(frames), output).expect("a block");
                black_box(clip.has_reported_idle());
            }
            at = (at + frames as u64) % round;
        });
    });
}

fn playing(c: &mut Criterion) {
    let forever = 1 << 40;
    let double = || map(1, 64.0, |_| 2.0);
    let cubic = clips(double(), ClipInterpolation::Cubic);
    bench(
        c,
        "100 clips, cubic, speed 2, 256 frames",
        cubic,
        256,
        forever,
    );
    let sinc = clips(double(), ClipInterpolation::Sinc);
    bench(
        c,
        "100 clips, sinc, speed 2, 256 frames",
        sinc,
        256,
        forever,
    );
    let dense = map(TimeMap::<Seconds>::CAPACITY, 64.0, |i| {
        if i % 2 == 0 { 0.75 } else { 1.25 }
    });
    let round = 64 * TimeMap::<Seconds>::CAPACITY as u64;
    let dense = clips(dense, ClipInterpolation::Cubic);
    bench(
        c,
        "100 clips, cubic, a marker every 64 frames, 64 frames",
        dense,
        64,
        round,
    );
}

criterion_group!(benches, playing);
criterion_main!(benches);
