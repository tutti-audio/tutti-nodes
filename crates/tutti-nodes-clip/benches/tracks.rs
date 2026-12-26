//! One node a clip against one reader a track: 1 000 streamed stereo clips on 20 tracks, 50 a
//! track, one after another and 4 s each, so that 20 sound at a time and each track starts 0.2 s
//! after the one before.
//!
//! The reader a track is this crate's streamed clip over the track's 50 regions laid end to end
//! in one source, which lives here only. It has no list of regions to look up, no crossfade and
//! no gain of a region, so its figures are the least such a reader could cost.
//!
//! Run one design a process, so that the resident memory is its own:
//! `cargo bench -p tutti-nodes-clip --bench tracks -- <design> <workers> [clips]`, where `clips`
//! is how many there are in all, 1 000 unless given, and the design is
//! `clips`, `tracks`, `starting` (only the clips that start while it renders, 220 of them, which
//! with `clips` separates what an idle node costs from what a sounding one does) or `stopped`
//! (the 1 000 clips on a stopped transport, each skipped after it is asked whether it wakes).

use arc_lend::Publisher;
use std::hint::black_box;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use tutti_buffers::{
    AudioBuf, BufferError, ChannelCount, ChannelMap, InterleavedMut, MaxBlock, Planes, SignalSpec,
};
use tutti_dsp_sample::SampleLayout;
use tutti_graph::{Graph, NodeKey, Port, Renderer, Wire};
use tutti_graph_node::{AudioInput, RenderConfig};
use tutti_nodes_clip::tutti_nodes_stream::{ClipSource, MemorySource};
use tutti_nodes_clip::{
    ClipFeeder, ClipValue, Filled, StreamCapacity, StreamedClip, StreamedClipHandle,
};
use tutti_tempo::TempoMap;
use tutti_timeline::{Playback, Transport};
use tutti_units::{Beat, BeatDuration, Bpm, Frame, SampleRate, Samples};

const RATE: usize = 48_000;
const TRACKS: usize = 20;
const CLIPS_A_TRACK: usize = 50;
/// The frames of a clip.
const CLIP: usize = 4 * RATE;
/// The seconds of audio rendered: half at each block size.
const PLAYED: usize = 40;
const SPEAKER: NodeKey = NodeKey::new(0);

/// The reads a design's feeders make of their sources.
#[derive(Default)]
struct Reads {
    reads: AtomicU64,
    frames: AtomicU64,
}

struct Counted(MemorySource, Arc<Reads>);

impl ClipSource<f32> for Counted {
    type Error = BufferError;

    fn spec(&self) -> SignalSpec {
        ClipSource::<f32>::spec(&self.0)
    }

    fn frames(&self) -> Samples {
        ClipSource::<f32>::frames(&self.0)
    }

    fn position(&self) -> Frame {
        ClipSource::<f32>::position(&self.0)
    }

    fn seek(&mut self, frame: Frame) -> Result<(), BufferError> {
        ClipSource::<f32>::seek(&mut self.0, frame)
    }

    fn read(&mut self, out: InterleavedMut<'_, f32>) -> Result<Samples, BufferError> {
        let read = self.0.read(out)?;
        self.1.reads.fetch_add(1, Ordering::Relaxed);
        self.1
            .frames
            .fetch_add(read.get() as u64, Ordering::Relaxed);
        Ok(read)
    }
}

/// One node of the graph, off the audio thread.
struct Player {
    handle: StreamedClipHandle<f32>,
    feeder: ClipFeeder<f32, Counted>,
}

struct Session {
    graph: Graph<f32>,
    renderer: Renderer<f32>,
    speaker: Port<AudioInput>,
    transport: Publisher<Transport>,
    nodes: Vec<Player>,
    reads: Arc<Reads>,
}

fn stereo(frames: usize) -> Arc<AudioBuf<f32>> {
    let samples: Vec<f32> = (0..2 * frames)
        .map(|n| ((n % 4_801) as f32 * 0.01).sin() * 0.01)
        .collect();
    Arc::new(AudioBuf::from_planes(
        SampleRate::HZ_48000,
        Planes::new(&samples, ChannelCount::STEREO).expect("planes"),
    ))
}

impl Session {
    fn new(workers: usize, rolling: bool) -> Self {
        let parts = Graph::<f32>::builder()
            .max_block(MaxBlock::new(Samples::new(512)).expect("a block"))
            .workers(workers)
            .build()
            .expect("a graph");
        let mut graph = parts.graph;
        let speaker = graph
            .add_output(SPEAKER, ChannelMap::STEREO)
            .expect("an output");
        let transport = Transport::new(
            TempoMap::constant(Bpm::new(120.0).expect("a tempo")),
            Default::default(),
            SampleRate::HZ_48000,
            Samples::new(512),
        );
        let playback = match rolling {
            true => Playback::Playing {
                since: Frame::ZERO,
                from: Beat::ZERO,
            },
            false => Playback::Stopped { beat: Beat::ZERO },
        };
        let transport = transport.with_playback(playback).expect("a beat");
        Self {
            graph,
            renderer: parts.renderer,
            speaker,
            transport: Publisher::new(transport),
            nodes: Vec::new(),
            reads: Arc::default(),
        }
    }

    /// Adds a clip of `source` that starts `seconds` into the song, and wires it to the output.
    fn add(&mut self, key: NodeKey, source: &Arc<AudioBuf<f32>>, seconds: f64) -> Player {
        let source = Counted(
            MemorySource::new(Arc::clone(source)),
            Arc::clone(&self.reads),
        );
        let frames = ClipSource::frames(&source);
        let (node, mut handle, feeder) = StreamedClip::<f32>::new(
            &RenderConfig::default(),
            ChannelMap::STEREO,
            &self.transport,
            source,
            StreamCapacity::default(),
        )
        .expect("a clip");
        let layout = SampleLayout::new(frames).expect("a layout");
        // Two beats a second.
        let value = ClipValue::streamed(layout, Beat::new(2.0 * seconds))
            .with_length(BeatDuration::new(2.0 * (frames.get() / RATE) as f64));
        handle.set(value).expect("a value");
        let declaration = self
            .graph
            .add(key, node)
            .map_err(|error| error.to_string())
            .expect("a node");
        let [out] = declaration.audio_outputs().indices().expect("one output");
        self.graph
            .connect(Wire::audio(Port::new(key, out), self.speaker))
            .expect("a wire");
        Player { handle, feeder }
    }

    /// Fills every feeder until it has nothing to read.
    fn feed(&mut self) {
        for player in &mut self.nodes {
            while matches!(player.feeder.fill().expect("a fill"), Filled::Read { .. }) {}
        }
    }

    /// Renders one block and returns how long it took, in nanoseconds.
    fn render(&mut self, frames: usize) -> u64 {
        let renderer = &mut self.renderer;
        let start = Instant::now();
        renderer.render(Samples::new(frames), |_, _, planes| {
            black_box(planes.plane(0)[0]);
        });
        start.elapsed().as_nanos() as u64
    }

    fn buffers(&self) -> usize {
        self.nodes
            .iter()
            .map(|player| player.feeder.buffers())
            .sum()
    }

    fn missing(&self) -> u64 {
        self.nodes
            .iter()
            .map(|player| player.handle.readings.missing.get().lost)
            .sum()
    }
}

/// The resident memory of this process, in MiB.
fn resident() -> f64 {
    let status =
        std::fs::read_to_string("/proc/self/status").expect("the status of a Linux process");
    let kib = status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|kib| kib.parse::<f64>().ok())
        .expect("a resident size");
    kib / 1024.0
}

fn load() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// The median, the 99th and 99.9th percentiles and the most of `times`, in microseconds.
fn spread(times: &mut [u64]) -> String {
    times.sort_unstable();
    let at = |part: f64| times[((times.len() - 1) as f64 * part) as usize] as f64 / 1_000.0;
    format!(
        "median {:.1} p99 {:.1} p99.9 {:.1} max {:.1} us",
        at(0.5),
        at(0.99),
        at(0.999),
        at(1.0)
    )
}

fn main() {
    let args: Vec<String> = std::env::args()
        .skip(1)
        .filter(|arg| !arg.starts_with("--"))
        .collect();
    let (design, workers, clips_a_track) = match args.as_slice() {
        [design, workers] => (design, workers, CLIPS_A_TRACK),
        [design, workers, clips] => {
            let clips: usize = clips.parse().expect("a number of clips");
            (design, workers, clips / TRACKS)
        }
        // Without a design there is nothing to measure, as when a build runs every bench.
        _ => return,
    };
    let workers: usize = workers.parse().expect("a number of workers");
    let cores = std::thread::available_parallelism().map_or(0, usize::from);
    println!(
        "{design}, {workers} workers, {cores} cores, load {}",
        load()
    );

    let short = stereo(CLIP);
    let long = stereo(clips_a_track * CLIP);
    let before = resident();
    let mut session = Session::new(workers, design != "stopped");
    let mut key = 1;
    for track in 0..TRACKS {
        let offset = track as f64 * 0.2;
        let (clips, source) = match design.as_str() {
            "tracks" => (1, &long),
            // The clips that start before the last block that is rendered.
            "starting" => (PLAYED * RATE / CLIP + 1, &short),
            "clips" | "stopped" => (clips_a_track, &short),
            other => panic!("no design {other}"),
        };
        for clip in 0..clips {
            let seconds = offset + (clip * CLIP / RATE) as f64;
            let player = session.add(NodeKey::new(key), source, seconds);
            session.nodes.push(player);
            key += 1;
        }
    }
    let start = Instant::now();
    session.graph.commit().expect("a commit");
    println!(
        "nodes {}, first commit {:.2} ms",
        session.nodes.len(),
        start.elapsed().as_secs_f64() * 1e3
    );
    for _ in 0..16 {
        session.feed();
        session.render(64);
    }
    println!(
        "resident {:.1} MiB more, {} page buffers",
        resident() - before,
        session.buffers()
    );

    for frames in [64, 256] {
        let blocks = PLAYED / 2 * RATE / frames;
        // The feeders run about every 10 ms of audio.
        let every = 512 / frames;
        let mut times = Vec::with_capacity(blocks);
        let mut passes = Vec::with_capacity(blocks / every + 1);
        let (reads, read) = (
            session.reads.reads.load(Ordering::Relaxed),
            session.reads.frames.load(Ordering::Relaxed),
        );
        let missing = session.missing();
        let mut most = 0;
        for block in 0..blocks {
            times.push(session.render(frames));
            if block % every == 0 {
                let start = Instant::now();
                session.feed();
                passes.push(start.elapsed().as_nanos() as u64);
                most = most.max(session.buffers());
            }
        }
        let seconds = (blocks * frames) as f64 / RATE as f64;
        println!("block of {frames}: {}", spread(&mut times));
        println!("  a pass of the feeders: {}", spread(&mut passes));
        println!(
            "  reads: {:.1} a second, {:.2} MiB a second; most buffers {most}; missing {}",
            (session.reads.reads.load(Ordering::Relaxed) - reads) as f64 / seconds,
            (session.reads.frames.load(Ordering::Relaxed) - read) as f64 * 8.0
                / 1_048_576.0
                / seconds,
            session.missing() - missing,
        );
    }
    println!("resident {:.1} MiB more", resident() - before);

    // A node added and taken away, with the rest in place.
    let (mut added, mut committed, mut removed) = (Vec::new(), Vec::new(), Vec::new());
    for n in 0..50 {
        let key = NodeKey::new(1_000_000 + n);
        let start = Instant::now();
        let player = session.add(key, &short, 100_000.0);
        let commit = Instant::now();
        session.graph.commit().expect("a commit");
        committed.push(commit.elapsed().as_nanos() as u64);
        added.push(start.elapsed().as_nanos() as u64);
        for _ in 0..4 {
            session.render(64);
        }
        session.graph.reclaim();
        let start = Instant::now();
        session.graph.remove(key).expect("a node");
        session.graph.commit().expect("a commit");
        removed.push(start.elapsed().as_nanos() as u64);
        for _ in 0..4 {
            session.render(64);
        }
        session.graph.reclaim();
        drop(player);
    }
    println!("add a clip and commit: {}", spread(&mut added));
    println!("  of which the commit: {}", spread(&mut committed));
    println!("remove it and commit: {}", spread(&mut removed));
    println!("load {}", load());
}
