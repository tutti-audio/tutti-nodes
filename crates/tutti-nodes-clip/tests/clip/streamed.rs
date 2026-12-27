//! A clip over the pages of a source: with every page in it renders what a clip over memory
//! renders, and its pages belong to the node.

use crate::rig::*;
use arc_lend::Publisher;
use assert_no_alloc::assert_no_alloc;
use std::num::NonZeroUsize;
use std::sync::Arc;
use tutti_buffers::{AudioBuf, ChannelMap, MaxBlock};
use tutti_dsp_sample::{Direction, Loop, LoopMode, ReadRate, SampleLayout};
use tutti_graph::{Graph, NodeKey, Port, Wire};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, AudioOutput, OutputFrame, PrepareError, RenderConfig};
use tutti_nodes_clip::Generation;
use tutti_nodes_clip::tutti_nodes_stream::{ClipSource, MemorySource};
use tutti_nodes_clip::{
    Clip, ClipAudio, ClipError, ClipFade, ClipFeeder, ClipInterpolation, ClipMap, ClipValue,
    FeedError, Filled, StreamCapacity, StreamedClip, StreamedClipHandle,
};
use tutti_timeline::{Command, Machine, SecondsPerSecond, Segment, TimeMap, Transport};
use tutti_units::{Beat, BeatDuration, Frame, Gain, SampleRate, Samples, Seconds};

pub(crate) const FRAMES: usize = 8_000;

pub(crate) type Source = MemorySource<f32>;

pub(crate) fn capacity(page: usize) -> StreamCapacity {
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

    fn layout(&self, frames: usize) -> SampleLayout {
        let mut layout = SampleLayout::new(Samples::new(frames)).unwrap();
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

/// A stereo take of `frames` frames whose every frame and channel differ.
fn take(frames: usize) -> Arc<AudioBuf<f32>> {
    audio(frames, 2, |n, c| {
        let x = (n * 2 + c) as f32;
        (x * 0.137).sin() * 0.5 + x / 65_536.0
    })
}

/// The frames `frames` of the first channel of the ramp.
fn ramp_frames(frames: std::ops::Range<usize>) -> Vec<f32> {
    frames.map(|n| ramp(n, 0) as f32).collect()
}

/// A streamed clip node, its handle and its feeder, over `take`.
pub(crate) struct Streaming<S: ClipSource<f32> = Source> {
    pub(crate) node: StreamedClip<f32>,
    pub(crate) handle: StreamedClipHandle<f32>,
    pub(crate) feeder: ClipFeeder<f32, S>,
    pub(crate) transport: Publisher<Transport>,
    /// What moves the transport, as an app does: by commands.
    pub(crate) machine: Machine,
}

impl<S: ClipSource<f32>> Streaming<S> {
    /// As [`Rig::roll_at`], before the block of frame `now`.
    pub(crate) fn roll_at(&mut self, now: usize, beat: f64) {
        let now = Frame::new(now as u64);
        roll_at(&mut self.machine, &self.transport, beat, now);
    }

    /// As [`Rig::command`], before the block of frame `now`.
    pub(crate) fn command(&mut self, now: usize, command: Command) {
        let now = Frame::new(now as u64);
        give(&mut self.machine, &self.transport, command, now);
    }

    /// As [`Rig::stop_on`], before the block of frame `now`.
    pub(crate) fn stop_on(&mut self, now: usize, beat: f64) {
        let now = Frame::new(now as u64);
        stop_on(&mut self.machine, &self.transport, beat, now);
    }
}

fn streaming(channels: ChannelMap, source: Source, page: usize, at: Transport) -> Streaming {
    streaming_with(channels, source, capacity(page), at)
}

pub(crate) fn streaming_with<S: ClipSource<f32>>(
    channels: ChannelMap,
    source: S,
    capacity: StreamCapacity,
    at: Transport,
) -> Streaming<S> {
    let machine = Machine::new(at.clone());
    let transport = Publisher::new(at);
    let (node, handle, feeder) = StreamedClip::<f32>::new(
        &RenderConfig::default(),
        channels,
        &transport,
        source,
        capacity,
    )
    .unwrap();
    Streaming {
        node,
        handle,
        feeder,
        transport,
        machine,
    }
}

/// Fills until nothing more is sent.
pub(crate) fn load<S: ClipSource<f32>>(feeder: &mut ClipFeeder<f32, S>) {
    for _ in 0..FRAMES {
        if !matches!(feeder.fill().unwrap(), Filled::Read { .. }) {
            return;
        }
    }
    panic!("no end to the pages sent");
}

/// A node being rendered, block by block.
pub(crate) struct Rendering {
    pub(crate) rig: NodeRig<f32>,
    port: AudioOutput,
    pub(crate) out: Vec<Vec<f32>>,
}

impl Rendering {
    pub(crate) fn over(node: &mut impl tutti_graph_node::Node<f32>) -> Self {
        let rig = NodeRig::prepare(node, RenderConfig::default()).unwrap();
        let [port] = rig.declaration().audio_outputs().indices().unwrap();
        let width = 2;
        Self {
            rig,
            port,
            out: vec![Vec::new(); width],
        }
    }

    pub(crate) fn frame(&self) -> usize {
        self.out[0].len()
    }

    pub(crate) fn block(&mut self, frames: usize) {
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
    /// A seek where the transport rolls, a play from the beat where it is stopped.
    Roll(f64),
    Stop(f64),
    Loop(Option<(f64, f64)>),
    Tempo(f64),
    Render(usize),
}

/// Renders `steps` with a memory clip and with a streamed one, pages of `page` frames all in, and
/// checks that the two outputs are the same bit for bit.
#[track_caller]
fn same(name: &str, page: usize, steps: &[Step]) {
    same_over(name, FRAMES, capacity(page), steps);
}

/// [`same`] over a take of `frames` frames, streamed with `capacity`, the feeder run before each
/// block. Returns the most page buffers alive at once.
#[track_caller]
fn same_over(name: &str, frames: usize, capacity: StreamCapacity, steps: &[Step]) -> usize {
    let length = frames;
    let take = take(length);
    let mut buffers = 0;
    let start = playing(0, 0.0);

    let mut memory_machine = Machine::new(start.clone());
    let memory_transport = Publisher::new(start.clone());
    let (mut memory, mut memory_handle) = Clip::<f32>::new(
        &RenderConfig::default(),
        ChannelMap::STEREO,
        &memory_transport,
    );
    let mut streamed = streaming_with(
        ChannelMap::STEREO,
        MemorySource::new(Arc::clone(&take)),
        capacity,
        start,
    );

    let mut a = Rendering::over(&mut memory);
    let mut b = Rendering::over(&mut streamed.node);
    let sizes = [64, 1, 511, 37, 128, 512, 3];
    let mut size = sizes.iter().cycle();
    for step in steps {
        match step {
            Step::Set(shape) => {
                let audio = ClipAudio::Float(Arc::clone(&take));
                let value = ClipValue::new(audio, shape.layout(length), Beat::new(shape.start));
                memory_handle.set(shape.apply(value)).unwrap();
                let value = ClipValue::streamed(shape.layout(length), Beat::new(shape.start));
                streamed.handle.set(shape.apply(value)).unwrap();
            }
            &Step::Roll(beat) => {
                let now = Frame::new(a.frame() as u64);
                roll_at(&mut memory_machine, &memory_transport, beat, now);
                streamed.roll_at(b.frame(), beat);
            }
            &Step::Stop(beat) => {
                let now = Frame::new(a.frame() as u64);
                stop_on(&mut memory_machine, &memory_transport, beat, now);
                streamed.stop_on(b.frame(), beat);
            }
            &Step::Loop(region) => {
                let now = Frame::new(a.frame() as u64);
                give(&mut memory_machine, &memory_transport, loop_of(region), now);
                streamed.command(b.frame(), loop_of(region));
            }
            &Step::Tempo(bpm) => {
                let now = Frame::new(a.frame() as u64);
                give(&mut memory_machine, &memory_transport, tempo(bpm), now);
                streamed.command(b.frame(), tempo(bpm));
            }
            Step::Render(frames) => {
                let to = a.frame() + frames;
                while a.frame() < to {
                    let frames = (*size.next().unwrap()).min(to - a.frame());
                    load(&mut streamed.feeder);
                    buffers = buffers.max(streamed.feeder.buffers());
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
    buffers
}

#[test]
fn with_every_page_in_it_renders_what_a_memory_clip_renders() {
    use Step::{Loop, Render, Roll, Set, Stop, Tempo};
    same(
        "seeks, a stop, a transport loop and a tempo change",
        64,
        &[
            Set(Shape::at(0.01)),
            Render(2_000),
            Roll(0.2),
            Render(900),
            Stop(0.1),
            Render(300),
            Roll(0.05),
            Render(500),
            Loop(Some((0.02, 0.1))),
            Roll(0.0),
            Render(5_000),
            Loop(None),
            Tempo(97.0),
            Roll(0.05),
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

/// Stopped, the node is skipped once it has what it needs to be prepared; pages that arrive
/// after wake it, so that they are taken in, and it is skipped again.
#[test]
fn pages_that_arrive_wake_an_idle_node() {
    let capacity = StreamCapacity {
        margin: Seconds::new(0.002),
        lookahead: Seconds::new(0.02),
        ..capacity(64)
    };
    let mut streamed = streaming_with(
        ChannelMap::MONO,
        MemorySource::new(ramps(FRAMES, 1)),
        capacity,
        stopped(0.0),
    );
    let layout = SampleLayout::new(Samples::new(FRAMES)).unwrap();
    streamed
        .handle
        .set(ClipValue::streamed(layout, Beat::new(0.0)))
        .unwrap();
    let mut out = Rendering::over(&mut streamed.node);
    out.rig.honour_idle(true);
    let skipped = |out: &mut Rendering| {
        out.block(64);
        out.block(64);
        out.rig.is_skipped()
    };
    assert!(!skipped(&mut out), "with no page it is not prepared");
    // The margin and the frames a node composes past it are in the first eight pages, of
    // nineteen in the lookahead.
    for _ in 0..8 {
        streamed.feeder.fill().unwrap();
    }
    assert!(skipped(&mut out));
    load(&mut streamed.feeder);
    out.block(64);
    assert!(!out.rig.is_skipped(), "the rest of the lookahead");
    assert!(skipped(&mut out));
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

/// A take far longer than the lookahead.
pub(crate) const LONG: usize = 200_000;

/// Pages of 1024 frames and a lookahead of 50 ms: 7 slots for a take of 196 pages.
pub(crate) fn short_sighted() -> StreamCapacity {
    StreamCapacity {
        lookahead: Seconds::new(0.05),
        margin: Seconds::new(0.0),
        ..capacity(1_024)
    }
}

/// Stops the transport on a beat, and lets the pages of what a play would read from there be
/// loaded before it plays.
fn locate(stopped_on: f64, rolls_on: f64) -> [Step; 3] {
    [
        Step::Stop(stopped_on),
        Step::Render(4_096),
        Step::Roll(rolls_on),
    ]
}

/// A map whose source time jumps twice.
fn jumping() -> Option<ClipMap> {
    let segment = |start: f64, source: f64, slope: f64| Segment::<Seconds> {
        start: Seconds::new(start),
        source: Seconds::new(source),
        slope: SecondsPerSecond::new(slope).unwrap(),
    };
    let segments = [
        segment(0.0, 0.5, 1.0),
        segment(0.04, 2.0, 0.5),
        segment(0.1, 3.5, 1.9),
        segment(0.16, 1.0, 1.0),
    ];
    Some(TimeMap::new(segments).unwrap().into())
}

/// Over a source far longer than the lookahead, what plays comes from what the feeder planned
/// ahead: the pages of a rolling transport, its loop, a source loop, the jumps of a map and a
/// clip that starts later, with no more than a handful of pages at a time.
#[test]
fn what_is_read_is_loaded_in_time() {
    use Step::{Loop, Render, Roll, Set, Stop, Tempo};
    let mut steps = vec![Set(Shape::at(0.0)), Render(12_000)];
    // A transport loop that ends just short of a page, which only the run on past the wrap reads.
    steps.push(Stop(1.0));
    steps.push(Loop(Some((1.0, 25_592.0 / 24_000.0))));
    steps.extend(locate(1.0, 1.0));
    steps.push(Render(9_000));
    steps.push(Loop(None));
    steps.extend(locate(6.0, 6.0));
    steps.push(Render(3_000));
    steps.extend([Tempo(97.0), Roll(3.0)]);
    let buffers = same_over(
        "rolling and a transport loop",
        LONG,
        short_sighted(),
        &steps,
    );
    // At most one a slot and two more.
    assert!((4..=9).contains(&buffers), "{buffers} buffers");

    let shaped = |shape: Shape| {
        let mut steps = vec![Step::Stop(0.0), Set(shape), Render(4_096)];
        steps.extend([Roll(0.0), Render(20_000)]);
        steps
    };
    let looped = Shape {
        looped: Some((100_000, 101_632)),
        map: speed(1.0),
        ..Shape::at(0.0)
    };
    let into_the_loop = Shape {
        map: jumping(),
        ..looped.clone()
    };
    for (name, shape) in [
        (
            "a map that jumps",
            Shape {
                map: jumping(),
                ..Shape::at(0.0)
            },
        ),
        ("a source loop", into_the_loop),
        (
            "reversed, warped by the beat",
            Shape {
                reverse: true,
                map: Some(beat_map(0.9).into()),
                ..Shape::at(0.1)
            },
        ),
        (
            "a sinc at nearly twice the speed",
            Shape {
                map: speed(1.9),
                interpolation: ClipInterpolation::Sinc,
                length: Some(0.5),
                ..Shape::at(0.2)
            },
        ),
    ] {
        same_over(name, LONG, short_sighted(), &shaped(shape));
    }
}

/// Stopped, the feeder reads ahead for what a play would need, so the first block that plays has
/// it all.
#[test]
fn a_stopped_transport_reads_ahead_for_a_play() {
    let mut streamed = streaming_with(
        ChannelMap::MONO,
        MemorySource::new(ramps(LONG, 1)),
        short_sighted(),
        stopped(2.0),
    );
    let layout = SampleLayout::new(Samples::new(LONG)).unwrap();
    streamed
        .handle
        .set(ClipValue::streamed(layout, Beat::new(0.0)))
        .unwrap();
    let mut out = Rendering::over(&mut streamed.node);
    for _ in 0..64 {
        load(&mut streamed.feeder);
        out.block(64);
    }
    streamed.roll_at(out.frame(), 2.0);
    let at = out.frame();
    out.block(512);
    // Beat 2 is frame 48 000, past the 64 frames the start fades in over.
    for (n, sample) in out.out[0][at..].iter().enumerate().skip(64) {
        assert_eq!(*sample, ramp(48_000 + n, 0) as f32, "frame {n}");
    }
}

/// A clip further off than the lookahead holds no page buffers, and lets go of the ones it had
/// once the playhead leaves it.
#[test]
fn a_clip_far_from_the_playhead_holds_no_buffers() {
    let mut streamed = streaming_with(
        ChannelMap::MONO,
        MemorySource::new(ramps(LONG, 1)),
        short_sighted(),
        playing(0, 0.0),
    );
    let layout = SampleLayout::new(Samples::new(LONG)).unwrap();
    streamed
        .handle
        .set(ClipValue::streamed(layout, Beat::new(8.0)))
        .unwrap();
    let mut out = Rendering::over(&mut streamed.node);
    let play = |out: &mut Rendering, feeder: &mut ClipFeeder<f32, Source>| {
        for _ in 0..64 {
            load(feeder);
            out.block(64);
        }
    };
    play(&mut out, &mut streamed.feeder);
    assert_eq!(streamed.feeder.buffers(), 0);
    streamed.roll_at(out.frame(), 8.0);
    play(&mut out, &mut streamed.feeder);
    assert!(streamed.feeder.buffers() > 0);
    streamed.roll_at(out.frame(), 0.0);
    play(&mut out, &mut streamed.feeder);
    assert_eq!(streamed.feeder.buffers(), 0);
}

/// `sent` is the value planned for, and `within` is the lookahead once everything is sent and
/// nothing after a seek until it is again.
#[test]
fn a_fill_says_what_it_planned_for_and_how_long_it_lasts() {
    let mut streamed = streaming_with(
        ChannelMap::MONO,
        MemorySource::new(ramps(LONG, 1)),
        short_sighted(),
        playing(0, 0.0),
    );
    let layout = SampleLayout::new(Samples::new(LONG)).unwrap();
    let set = streamed
        .handle
        .set(ClipValue::streamed(layout, Beat::new(0.0)))
        .unwrap();
    let mut last = None;
    for _ in 0..LONG {
        match streamed.feeder.fill().unwrap() {
            Filled::Read { within } => assert_eq!(within, Seconds::new(0.0)),
            done => {
                last = Some(done);
                break;
            }
        }
    }
    // 2 400 frames of lookahead at 48 kHz.
    let ready = Filled::Ready {
        sent: set,
        cues_sent: Generation::new(0),
        within: Seconds::new(0.05),
        refused: None,
    };
    assert_eq!(last, Some(ready));
    // Another value over the same pages is planned for in turn.
    let again = streamed
        .handle
        .set(ClipValue::streamed(layout, Beat::new(0.0)))
        .unwrap();
    assert_ne!(again, set);
    let ready = Filled::Ready {
        sent: again,
        cues_sent: Generation::new(0),
        within: Seconds::new(0.05),
        refused: None,
    };
    assert_eq!(streamed.feeder.fill().unwrap(), ready);
    // Seeks before the node has answered: each page it replaces stays the node's until then, so
    // the buffers run out.
    let mut answer = ready;
    for beat in [4.0, 6.0, 7.0, 2.0, 5.0, 3.0, 1.0, 4.0, 6.0, 7.0, 2.0, 5.0] {
        streamed.roll_at(0, beat);
        for _ in 0..64 {
            answer = streamed.feeder.fill().unwrap();
            let Filled::Read { within } = answer else {
                break;
            };
            assert_eq!(within, Seconds::new(0.0));
        }
    }
    let waiting = Filled::Waiting {
        within: Seconds::new(0.0),
    };
    assert_eq!(answer, waiting);
}

#[test]
fn a_feeder_can_move_to_another_thread() {
    fn sent<T: Send>() {}
    sent::<ClipFeeder<f32, Source>>();
}

/// A lookahead is finite and zero or longer. A very long one keeps no more than the source's
/// pages, and a fill under a transport loop plans a bounded part of it.
#[test]
fn a_lookahead_is_checked_and_bounded() {
    let refused = |lookahead: f64| {
        let transport = Publisher::new(playing(0, 0.0));
        StreamedClip::<f32>::new(
            &RenderConfig::default(),
            ChannelMap::MONO,
            &transport,
            MemorySource::new(ramps(4_000, 1)),
            StreamCapacity {
                lookahead: Seconds::new(lookahead),
                ..capacity(1_024)
            },
        )
        .err()
    };
    for lookahead in [f64::NAN, f64::INFINITY, -1.0] {
        let error = refused(lookahead);
        assert!(
            matches!(error, Some(ClipError::Lookahead { .. })),
            "{lookahead}: {error:?}"
        );
    }
    assert!(refused(0.0).is_none());

    let mut streamed = streaming_with(
        ChannelMap::MONO,
        MemorySource::new(ramps(4_000, 1)),
        StreamCapacity {
            lookahead: Seconds::new(1e12),
            ..capacity(1_024)
        },
        looped(playing(0, 0.0), 0.0, 2.0),
    );
    let layout = SampleLayout::new(Samples::new(4_000)).unwrap();
    streamed
        .handle
        .set(ClipValue::streamed(layout, Beat::new(0.0)))
        .unwrap();
    let mut last = streamed.feeder.fill().unwrap();
    for _ in 0..16 {
        if matches!(last, Filled::Read { .. }) {
            last = streamed.feeder.fill().unwrap();
        }
    }
    // Four pages of the source.
    assert_eq!(streamed.feeder.buffers(), 4);
    let Filled::Ready {
        within,
        refused: None,
        ..
    } = last
    else {
        panic!("{last:?}");
    };
    // 8 192 pieces of a loop one second long, where the whole lookahead is 89 478 seconds.
    assert!((1_000.0..10_000.0).contains(&within.get()), "{within:?}");
}

/// A map of many short segments, each reading its own place of the source, is planned segment by
/// segment: one plan loads all of them.
#[test]
fn every_segment_of_a_long_map_is_loaded() {
    let segments: Vec<Segment<Seconds>> = (0..60)
        .map(|n| Segment {
            start: Seconds::new(n as f64 * 0.0015),
            source: Seconds::new(0.05 + n as f64 * 0.05),
            slope: SecondsPerSecond::new(1.0).unwrap(),
        })
        .collect();
    // Room for a page a segment.
    let capacity = StreamCapacity {
        lookahead: Seconds::new(1.0),
        ..short_sighted()
    };
    let source = MemorySource::new(ramps(LONG, 1));
    let mut streamed = streaming_with(ChannelMap::MONO, source, capacity, playing(0, 0.0));
    let layout = SampleLayout::new(Samples::new(LONG)).unwrap();
    let value = ClipValue::streamed(layout, Beat::new(0.0));
    streamed
        .handle
        .set(value.with_map(TimeMap::new(segments).unwrap()))
        .unwrap();
    load(&mut streamed.feeder);
    let mut out = Rendering::over(&mut streamed.node);
    for _ in 0..80 {
        out.block(64);
    }
    assert_eq!(streamed.handle.readings.missing.get().lost, 0);
}

/// The first channel of the block of `frames` frames at output frame `at`.
fn block_at(rig: &mut NodeRig<f32>, at: usize, frames: usize) -> Vec<f32> {
    let output = OutputFrame::new(Frame::new(at as u64), Alignment::ZERO, Arrival::ZERO);
    rig.run(Samples::new(frames), output).unwrap();
    let [port] = rig.declaration().audio_outputs().indices().unwrap();
    rig.audio_output(port).plane(0).to_vec()
}

/// A clip that comes, or is moved, under a transport that has played for long has its first pages
/// there, once the feeder knows how far the graph is.
#[test]
fn a_clip_that_comes_while_it_plays_misses_nothing() {
    const NOW: usize = 200_000;
    let take = take(480_000);
    let layout = SampleLayout::new(Samples::new(480_000)).unwrap();
    let config = RenderConfig::default();
    let transport = Publisher::new(playing(0, 0.0));
    let (mut memory, mut memory_handle) = Clip::new(&config, ChannelMap::STEREO, &transport);
    let audio = ClipAudio::Float(Arc::clone(&take));
    let value = ClipValue::new(audio, layout, Beat::ZERO);
    memory_handle.set(value).unwrap();
    let mut memory = NodeRig::prepare(&mut memory, config).unwrap();
    let expected = block_at(&mut memory, NOW, 512);
    assert!(expected.iter().any(|x| x.abs() > 0.1));

    for is_moved in [false, true] {
        let source = MemorySource::new(Arc::clone(&take));
        let at = playing(0, 0.0);
        let mut streamed = streaming(ChannelMap::STEREO, source, 1_024, at);
        let mut rig = NodeRig::prepare(&mut streamed.node, config).unwrap();
        if is_moved {
            let far = ClipValue::streamed(layout, Beat::new(1_000.0));
            streamed.handle.set(far).unwrap();
            load(&mut streamed.feeder);
            assert_eq!(block_at(&mut rig, 0, 512), [0.0; 512]);
        }
        let now = ClipValue::streamed(layout, Beat::ZERO);
        streamed.handle.set(now).unwrap();
        streamed.feeder.advance_to(Frame::new(NOW as u64));
        load(&mut streamed.feeder);
        assert_eq!(block_at(&mut rig, NOW, 512), expected, "moved: {is_moved}");
        assert_eq!(streamed.handle.readings.missing.get().lost, 0);
    }
}
