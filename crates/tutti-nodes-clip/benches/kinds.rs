//! What a block of each kind of clip costs: 32 stereo clips at speed 1.25 in blocks of 256
//! frames, loaded or streamed, following their speed or keeping their pitch.
//!
//! The reading of the streamed ones runs between blocks and is not measured.

mod feeder;

use arc_lend::Publisher;
use criterion::{Criterion, criterion_group, criterion_main};
use feeder::{ClipFeeder, split_for_hand_feeding};
use std::convert::Infallible;
use std::hint::black_box;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tutti_buffers::{AudioBuf, ChannelCount, Planes};
use tutti_dsp_sample::{Loop, LoopMode, SampleLayout};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
use tutti_nodes_clip::tutti_nodes_stream::MemorySource;
use tutti_nodes_clip::{Clip, ClipConfig, ClipPitch, ClipSound, VocoderSettings};
use tutti_tempo::TempoMap;
use tutti_timeline::{Playback, SecondsPerSecond, Segment, TimeMap, Transport};
use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples, Seconds};

const CLIPS: usize = 32;
const FILE: usize = 480_000;
const BLOCK: usize = 256;

fn source_audio() -> Arc<AudioBuf<f32>> {
    let samples: Vec<f32> = (0..2 * FILE).map(|n| (n as f32 * 0.01).sin()).collect();
    Arc::new(AudioBuf::from_planes(
        SampleRate::HZ_48000,
        Planes::new(&samples, ChannelCount::STEREO).expect("planes"),
    ))
}

struct PlayingClips {
    nodes: Vec<NodeRig<f32>>,
    feeders: Vec<ClipFeeder>,
    block: u64,
}

impl PlayingClips {
    fn new(is_streamed: bool, pitch: ClipPitch) -> Self {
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
        let take = source_audio();
        let looped = Loop::new(Samples::ZERO..Samples::new(FILE)).expect("a loop");
        let layout = SampleLayout::new(take.frames())
            .and_then(|layout| layout.with_loop(LoopMode::Continuous(looped)))
            .expect("a layout");
        let map = TimeMap::<Seconds>::new([Segment {
            start: Seconds::new(0.0),
            source: Seconds::new(0.0),
            slope: SecondsPerSecond::new(1.25).expect("a speed"),
        }])
        .expect("a map");
        let (nodes, readings) = (0..CLIPS)
            .map(|_| {
                let audio = Arc::clone(&take);
                let sound = if is_streamed {
                    ClipSound::streamed(move || {
                        Ok::<_, Infallible>(MemorySource::new(Arc::clone(&audio)))
                    })
                    .expect("a source")
                } else {
                    ClipSound::from(audio)
                };
                let config = ClipConfig::new(Beat::ZERO)
                    .with_layout(layout)
                    .with_map(map.clone())
                    .with_pitch(pitch);
                let (mut node, reading) =
                    split_for_hand_feeding(Clip::new(&transport, sound, config).expect("a clip"));
                let setup = NodeRig::prepare(&mut node, RenderConfig::default()).expect("a node");
                (setup, reading)
            })
            .unzip();
        let mut clips = Self {
            nodes,
            feeders: readings,
            block: 0,
        };
        // Past the start, primings and all.
        for _ in 0..400 {
            clips.render();
        }
        clips
    }

    /// Reads for the streamed ones about every 10 ms, then renders a block of every clip and
    /// returns how long that took.
    fn render(&mut self) -> Duration {
        if self.block.is_multiple_of(2) {
            self.feeders.iter_mut().for_each(ClipFeeder::fill);
        }
        let start = Frame::new(self.block * BLOCK as u64);
        let output = OutputFrame::new(start, Alignment::ZERO, Arrival::ZERO)
            .following((self.block > 0).then_some(start));
        self.block += 1;
        let timed = Instant::now();
        for clip in &mut self.nodes {
            clip.run(Samples::new(BLOCK), output).expect("a block");
            black_box(clip.has_reported_idle());
        }
        timed.elapsed()
    }

    fn frames_not_loaded(&self) -> usize {
        self.feeders
            .iter()
            .map(|reading| reading.controls.losses().not_loaded.get())
            .sum()
    }
}

fn bench_clip_kinds(c: &mut Criterion) {
    let direct = ClipPitch::default();
    let kept = ClipPitch::Kept(VocoderSettings::new());
    for (name, is_streamed, pitch) in [
        ("loaded", false, direct),
        ("streamed", true, direct),
        ("loaded, pitch kept", false, kept),
        ("streamed, pitch kept", true, kept),
    ] {
        let mut clips = PlayingClips::new(is_streamed, pitch);
        c.bench_function(&format!("32 clips, {name}, 256 frames"), |b| {
            b.iter_custom(|blocks| (0..blocks).map(|_| clips.render()).sum());
        });
        assert_eq!(
            clips.frames_not_loaded(),
            0,
            "{name}: a block that missed its pages"
        );
    }
}

criterion_group!(benches, bench_clip_kinds);
criterion_main!(benches);
