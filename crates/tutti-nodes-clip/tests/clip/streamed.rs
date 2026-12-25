//! A clip over the pages of a source: with every page in it renders what a clip over memory
//! renders, and its pages belong to the node.

use crate::rig::*;
use assert_no_alloc::assert_no_alloc;
use std::num::NonZeroUsize;
use std::sync::Arc;
use tutti_buffers::{AudioBuf, ChannelMap, MaxBlock};
use tutti_dsp_sample::{Direction, Loop, LoopMode, ReadRate, SampleLayout};
use tutti_graph::{Graph, NodeKey, Port, Wire};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, AudioOutput, OutputFrame, PrepareError, RenderConfig};
use tutti_nodes_clip::tutti_nodes_stream::{FeedError, Filled, MemorySource};
use tutti_nodes_clip::{
    Clip, ClipAudio, ClipError, ClipFade, ClipFeeder, ClipInterpolation, ClipMap, ClipValue,
    Publisher, StreamCapacity, StreamedClip, StreamedClipHandle,
};
use tutti_timeline::{SecondsPerSecond, Segment, TimeMap, Transport};
use tutti_units::{Beat, BeatDuration, Frame, Gain, SampleRate, Samples, Seconds};

const FRAMES: usize = 8_000;

type Source = MemorySource<f32>;

fn capacity(page: usize) -> StreamCapacity {
    StreamCapacity {
        page: NonZeroUsize::new(page).unwrap(),
        ..StreamCapacity::default()
    }
}

/// Everything of a value but its audio.
#[derive(Clone)]
struct Shape {
    start: f64,
    length: Option<f64>,
    map: Option<ClipMap>,
    reverse: bool,
    looped: Option<(usize, usize)>,
    interpolation: ClipInterpolation,
    gain: f64,
    fades: bool,
}

impl Shape {
    fn at(start: f64) -> Self {
        Self {
            start,
            length: None,
            map: None,
            reverse: false,
            looped: None,
            interpolation: ClipInterpolation::Cubic,
            gain: 1.0,
            fades: false,
        }
    }

    fn layout(&self) -> SampleLayout {
        let mut layout = SampleLayout::new(Samples::new(FRAMES)).unwrap();
        if let Some((from, to)) = self.looped {
            let region = Samples::new(from)..Samples::new(to);
            layout = layout
                .with_loop(LoopMode::Continuous(Loop::new(region).unwrap()))
                .unwrap();
        }
        if self.reverse {
            layout = layout.with_direction(Direction::Reverse).unwrap();
        }
        layout
    }

    fn apply<A>(&self, mut value: ClipValue<f32, A>) -> ClipValue<f32, A> {
        if let Some(length) = self.length {
            value = value.with_length(BeatDuration::new(length));
        }
        if let Some(map) = &self.map {
            value = value.with_map(map.clone());
        }
        if self.fades {
            let fade = ClipFade::new(
                Seconds::new(0.01),
                tutti_nodes_clip::tutti_dsp_interpolation::Law::Linear,
            );
            value = value.with_fade_in(fade).with_fade_out(fade);
        }
        value
            .with_interpolation(self.interpolation)
            .with_gain(Gain::new(self.gain))
    }
}

/// A seconds map at `speed` from source time 0.
fn speed(speed: f64) -> Option<ClipMap> {
    let segment: Segment<Seconds> = Segment {
        start: Seconds::new(0.0),
        source: Seconds::new(0.0),
        slope: SecondsPerSecond::new(speed).unwrap(),
    };
    Some(TimeMap::new([segment]).unwrap().into())
}

/// A stereo take whose every frame and channel differ.
fn take() -> Arc<AudioBuf<f32>> {
    audio(FRAMES, 2, |n, c| {
        let x = (n * 2 + c) as f32;
        (x * 0.137).sin() * 0.5 + x / 65_536.0
    })
}

/// The frames `frames` of the first channel of the ramp.
fn ramp_frames(frames: std::ops::Range<usize>) -> Vec<f32> {
    frames.map(|n| ramp(n, 0) as f32).collect()
}

/// A streamed clip node, its handle and its feeder, over `take`.
struct Streaming {
    node: StreamedClip<f32>,
    handle: StreamedClipHandle<f32>,
    feeder: ClipFeeder<f32, Source>,
    transport: Publisher<Transport>,
}

fn streaming(channels: ChannelMap, source: Source, page: usize, at: Transport) -> Streaming {
    let transport = Publisher::new(at);
    let (node, handle, feeder) = StreamedClip::<f32>::new(
        &RenderConfig::default(),
        channels,
        &transport,
        source,
        capacity(page),
    )
    .unwrap();
    Streaming {
        node,
        handle,
        feeder,
        transport,
    }
}

/// Fills until nothing more is sent.
fn load(feeder: &mut ClipFeeder<f32, Source>) {
    for _ in 0..FRAMES {
        if feeder.fill().unwrap() != Filled::More {
            return;
        }
    }
    panic!("no end to the pages sent");
}

/// A node being rendered, block by block.
struct Rendering {
    rig: NodeRig<f32>,
    port: AudioOutput,
    out: Vec<Vec<f32>>,
}

impl Rendering {
    fn over(node: &mut impl tutti_graph_node::Node<f32>) -> Self {
        let rig = NodeRig::prepare(node, RenderConfig::default()).unwrap();
        let [port] = rig.declaration().audio_outputs().indices().unwrap();
        let width = 2;
        Self {
            rig,
            port,
            out: vec![Vec::new(); width],
        }
    }

    fn frame(&self) -> usize {
        self.out[0].len()
    }

    fn block(&mut self, frames: usize) {
        let at = Frame::new(self.frame() as u64);
        let follows = (self.frame() > 0).then_some(at);
        let output = OutputFrame::new(at, Alignment::ZERO, Arrival::ZERO).following(follows);
        let rig = &mut self.rig;
        assert_no_alloc(|| rig.run(Samples::new(frames), output)).unwrap();
        let planes = self.rig.audio_output(self.port);
        for (c, out) in self
            .out
            .iter_mut()
            .enumerate()
            .take(planes.channels().count())
        {
            out.extend_from_slice(planes.plane(c));
        }
    }
}

enum Step {
    Set(Shape),
    Publish(fn(usize) -> Transport),
    Render(usize),
}

/// Renders `steps` with a memory clip and with a streamed one, pages of `page` frames all in, and
/// checks that the two outputs are the same bit for bit.
#[track_caller]
fn same(name: &str, page: usize, steps: &[Step]) {
    let take = take();
    let start = playing(0, 0.0);

    let memory_transport = Publisher::new(start.clone());
    let (mut memory, mut memory_handle) = Clip::<f32>::new(
        &RenderConfig::default(),
        ChannelMap::STEREO,
        &memory_transport,
    );
    let mut streamed = streaming(
        ChannelMap::STEREO,
        MemorySource::new(Arc::clone(&take)),
        page,
        start,
    );
    load(&mut streamed.feeder);

    let mut a = Rendering::over(&mut memory);
    let mut b = Rendering::over(&mut streamed.node);
    let sizes = [64, 1, 511, 37, 128, 512, 3];
    let mut size = sizes.iter().cycle();
    for step in steps {
        match step {
            Step::Set(shape) => {
                let audio = ClipAudio::Float(Arc::clone(&take));
                let value = ClipValue::new(audio, shape.layout(), Beat::new(shape.start));
                memory_handle.set(shape.apply(value)).unwrap();
                let value = ClipValue::streamed(shape.layout(), Beat::new(shape.start));
                streamed.handle.set(shape.apply(value)).unwrap();
            }
            Step::Publish(transport) => {
                memory_transport.publish(transport(a.frame()));
                streamed.transport.publish(transport(b.frame()));
            }
            Step::Render(frames) => {
                let to = a.frame() + frames;
                while a.frame() < to {
                    let frames = (*size.next().unwrap()).min(to - a.frame());
                    a.block(frames);
                    b.block(frames);
                }
            }
        }
    }
    for c in 0..2 {
        let differs = a.out[c]
            .iter()
            .zip(&b.out[c])
            .position(|(a, b)| a.to_bits() != b.to_bits());
        assert_eq!(differs, None, "{name}: channel {c}");
    }
    let sounding = a.out[0].iter().filter(|x| **x != 0.0).count();
    assert!(sounding > a.frame() / 3, "{name}: {sounding} frames sound");
}

#[test]
fn with_every_page_in_it_renders_what_a_memory_clip_renders() {
    use Step::{Publish, Render, Set};
    same(
        "seeks, a stop, a transport loop and a tempo change",
        64,
        &[
            Set(Shape::at(0.01)),
            Render(2_000),
            Publish(|at| playing(at, 0.2)),
            Render(900),
            Publish(|_| stopped(0.1)),
            Render(300),
            Publish(|at| playing(at, 0.05)),
            Render(500),
            Publish(|at| looped(playing(at, 0.0), 0.02, 0.1)),
            Render(5_000),
            Publish(|at| transport(97.0, rolls(at, 0.05))),
            Render(2_000),
        ],
    );
    let warped = |start| Shape {
        length: Some(0.3),
        map: speed(1.75),
        fades: true,
        gain: 0.75,
        ..Shape::at(start)
    };
    same(
        "a speed, fades and a set of another",
        128,
        &[
            Set(warped(0.0)),
            Render(1_500),
            Set(Shape {
                map: speed(0.5),
                ..warped(0.0)
            }),
            Render(1_500),
            Set(Shape {
                map: Some(beat_map(0.75).into()),
                ..warped(0.01)
            }),
            Render(3_000),
        ],
    );
    let looped = Shape {
        looped: Some((1_000, 1_900)),
        ..Shape::at(0.0)
    };
    same(
        "a source loop, forward and reverse, cubic and sinc",
        256,
        &[
            Set(looped.clone()),
            Render(4_000),
            Set(Shape {
                reverse: true,
                map: speed(1.3),
                ..looped.clone()
            }),
            Render(4_000),
            // Only the interpolation changes.
            Set(Shape {
                reverse: true,
                map: speed(1.3),
                interpolation: ClipInterpolation::Sinc,
                ..looped.clone()
            }),
            Render(1_000),
            Set(Shape {
                interpolation: ClipInterpolation::Sinc,
                map: speed(1.9),
                ..looped
            }),
            Render(2_000),
        ],
    );
}

#[test]
fn a_frame_whose_page_is_not_in_is_silent_until_it_arrives() {
    let mut streamed = streaming(
        ChannelMap::MONO,
        MemorySource::new(ramps(FRAMES, 1)),
        64,
        playing(0, 0.0),
    );
    let layout = SampleLayout::new(Samples::new(FRAMES)).unwrap();
    streamed
        .handle
        .set(ClipValue::streamed(layout, Beat::new(0.0)))
        .unwrap();
    let mut out = Rendering::over(&mut streamed.node);
    out.block(512);
    assert!(out.out[0].iter().all(|x| *x == 0.0));
    load(&mut streamed.feeder);
    out.block(512);
    assert_eq!(out.out[0][576..1024], ramp_frames(576..1024));
}

/// Stopped and idle, the node is skipped; pages that arrive wake it, so that they are taken in,
/// and it is skipped again.
#[test]
fn pages_that_arrive_wake_an_idle_node() {
    let mut streamed = streaming(
        ChannelMap::MONO,
        MemorySource::new(ramps(FRAMES, 1)),
        64,
        stopped(0.0),
    );
    let mut out = Rendering::over(&mut streamed.node);
    out.rig.honour_idle(true);
    out.block(64);
    assert!(out.rig.has_reported_idle());
    out.block(64);
    assert!(out.rig.is_skipped());
    load(&mut streamed.feeder);
    out.block(64);
    assert!(!out.rig.is_skipped());
    out.block(64);
    assert!(out.rig.is_skipped());
}

/// The pages are the node's: a second processor reads what the first was sent, with nothing
/// loaded again, and there is one processor at a time.
#[test]
fn prepared_again_it_reads_the_pages_it_had() {
    let mut streamed = streaming(
        ChannelMap::MONO,
        MemorySource::new(ramps(FRAMES, 1)),
        64,
        playing(0, 0.0),
    );
    let layout = SampleLayout::new(Samples::new(FRAMES)).unwrap();
    streamed
        .handle
        .set(ClipValue::streamed(layout, Beat::new(0.0)))
        .unwrap();
    load(&mut streamed.feeder);
    let mut first = Rendering::over(&mut streamed.node);
    first.block(64);
    let again = NodeRig::<f32>::prepare(&mut streamed.node, RenderConfig::default());
    assert!(matches!(again, Err(PrepareError::Failed(_))));
    drop(first);
    let mut second = Rendering::over(&mut streamed.node);
    second.block(64);
    assert_eq!(second.out[0], ramp_frames(0..64));
}

/// A node removed in mid-play: nothing is allocated or freed by the renderer, and once the graph
/// has let go of the node the feeder is told so.
#[test]
fn a_node_removed_in_mid_play_frees_its_pages_off_the_audio_thread() {
    let parts = Graph::<f32>::builder()
        .max_block(MaxBlock::new(Samples::new(512)).unwrap())
        .workers(0)
        .build()
        .unwrap();
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);
    let mut streamed = streaming(
        ChannelMap::MONO,
        MemorySource::new(ramps(FRAMES, 1)),
        64,
        playing(0, 0.0),
    );
    let layout = SampleLayout::new(Samples::new(FRAMES)).unwrap();
    streamed
        .handle
        .set(ClipValue::streamed(layout, Beat::new(0.0)))
        .unwrap();
    load(&mut streamed.feeder);
    let key = NodeKey::new(1);
    let [port] = graph
        .add(key, streamed.node)
        .map_err(|error| error.to_string())
        .unwrap()
        .audio_outputs()
        .indices()
        .unwrap();
    let speaker = graph.add_output(NodeKey::new(9), ChannelMap::MONO).unwrap();
    graph
        .connect(Wire::audio(Port::new(key, port), speaker))
        .unwrap();
    graph.commit().unwrap();
    let mut render = |blocks: usize| {
        for _ in 0..blocks {
            assert_no_alloc(|| renderer.render(Samples::new(512), |_, _, _| {}));
        }
    };
    render(2);
    graph.remove(key).unwrap();
    graph.commit().unwrap();
    render(3);
    // The graph frees what it retired when the app asks.
    let mut answer = streamed.feeder.fill();
    for _ in 0..8 {
        graph.reclaim();
        render(1);
        answer = streamed.feeder.fill();
    }
    assert_eq!(answer, Err(FeedError::Detached));
}

#[test]
fn a_source_or_a_value_the_node_cannot_play_is_refused_by_name() {
    let config = RenderConfig::default();
    let transport = Publisher::new(stopped(0.0));
    let new = |channels, source, page| {
        StreamedClip::<f32>::new(&config, channels, &transport, source, capacity(page)).map(drop)
    };
    let mono = || MemorySource::new(ramps(100, 1));
    assert!(matches!(
        new(ChannelMap::STEREO, mono(), 64),
        Err(ClipError::Width { .. })
    ));
    let slow = MemorySource::new(AudioBuf::from_mono(SampleRate::HZ_44100, &[0.0; 100]));
    assert!(matches!(
        new(ChannelMap::MONO, slow, 64),
        Err(ClipError::Rate { .. })
    ));
    assert!(matches!(
        new(ChannelMap::MONO, mono(), 100),
        Err(ClipError::Pages(_))
    ));

    let mut streamed = streaming(ChannelMap::MONO, mono(), 64, stopped(0.0));
    let value = |frames: usize, at: f64| {
        let layout = SampleLayout::new(Samples::new(frames)).unwrap();
        let value = ClipValue::<f32, _>::streamed(layout, Beat::new(0.0));
        value.with_map(speed(at).unwrap())
    };
    assert!(matches!(
        streamed.handle.set(value(99, 1.0)),
        Err(ClipError::Layout { .. })
    ));
    let most = ReadRate::new(2.0).unwrap();
    assert_eq!(
        streamed.handle.set(value(100, 2.5)).map(drop),
        Err(ClipError::Capacity { speed: 2.5, most })
    );
    let set = streamed.handle.set(value(100, 2.0)).unwrap();
    assert!(!streamed.handle.applied().has_reached(set));
    Rendering::over(&mut streamed.node).block(64);
    assert!(streamed.handle.applied().has_reached(set));
}
