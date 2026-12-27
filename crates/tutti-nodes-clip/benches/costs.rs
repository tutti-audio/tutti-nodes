//! The CPU time and the memory of 100 streamed stereo clips that are idle, playing or failed, at
//! the pace of a device, their reading served between blocks on the same thread.
//!
//! `cargo bench -p tutti-nodes-clip --bench costs -- <idle|playing|failed>`

use std::convert::Infallible;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tutti_buffers::{
    AudioBuf, ChannelCount, ChannelMap, InterleavedMut, MaxBlock, Planes, SignalSpec,
};
use tutti_graph::{Graph, NodeKey, Port, Wire};
use tutti_nodes_clip::tutti_nodes_stream::{ClipSource, MemorySource};
use tutti_nodes_clip::{Clip, ClipConfig, ClipSound, TransportPublisher};
use tutti_tempo::TempoMap;
use tutti_timeline::{At, Command, Transport};
use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};

const RATE: usize = 48_000;
const BLOCK: usize = 512;
const CLIPS: usize = 100;
/// The seconds measured.
const MEASURED_SECONDS: usize = 10;

/// A source whose every read fails.
struct FailingSource(MemorySource<f32>);

impl ClipSource<f32> for FailingSource {
    type Error = io::Error;

    fn spec(&self) -> SignalSpec {
        ClipSource::<f32>::spec(&self.0)
    }

    fn frames(&self) -> Samples {
        ClipSource::<f32>::frames(&self.0)
    }

    fn position(&self) -> Frame {
        ClipSource::<f32>::position(&self.0)
    }

    fn seek(&mut self, _: Frame) -> io::Result<()> {
        Err(io::Error::other("no disk"))
    }

    fn read(&mut self, _: InterleavedMut<'_, f32>) -> io::Result<Samples> {
        Err(io::Error::other("no disk"))
    }
}

/// The resident memory of this process, in MiB.
fn resident_mib() -> f64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|kib| kib.parse::<f64>().ok())
        .map_or(0.0, |kib| kib / 1024.0)
}

fn main() {
    let Some(design) = std::env::args().skip(1).find(|arg| !arg.starts_with("--")) else {
        // Without a design there is nothing to measure, as when a build runs every bench.
        return;
    };
    let samples: Vec<f32> = (0..2 * 20 * RATE)
        .map(|n| (n as f32 * 0.01).sin() * 0.01)
        .collect();
    let audio = Arc::new(AudioBuf::from_planes(
        SampleRate::HZ_48000,
        Planes::new(&samples, ChannelCount::STEREO).expect("planes"),
    ));
    let before = resident_mib();

    let parts = Graph::<f32>::builder()
        .max_block(MaxBlock::new(Samples::new(BLOCK)).expect("a block"))
        .workers(0)
        .build()
        .expect("a graph");
    let (mut graph, mut renderer, work_queue) = (parts.graph, parts.renderer, parts.work_queue);
    let speaker = graph
        .add_output(NodeKey::new(0), ChannelMap::STEREO)
        .expect("an output");
    let mut transport = TransportPublisher::new(Transport::new(
        TempoMap::constant(Bpm::new(120.0).expect("a tempo")),
        Default::default(),
        SampleRate::HZ_48000,
        Samples::new(BLOCK),
    ));
    let is_failed = design == "failed";
    let clips: Vec<_> = (1..=CLIPS as u64)
        .map(|n| {
            let audio = Arc::clone(&audio);
            let sound = if is_failed {
                ClipSound::streamed(move || {
                    Ok::<_, Infallible>(FailingSource(MemorySource::new(Arc::clone(&audio))))
                })
            } else {
                ClipSound::streamed(move || {
                    Ok::<_, Infallible>(MemorySource::new(Arc::clone(&audio)))
                })
            }
            .expect("a source");
            let config = ClipConfig::new(sound, Beat::ZERO);
            let (clip, controls) = Clip::new(&transport, config).expect("a clip");
            let key = NodeKey::new(n);
            let declaration = graph
                .add(key, clip)
                .map_err(|error| error.to_string())
                .expect("a node");
            let [out] = declaration.audio_outputs().indices().expect("one output");
            graph
                .connect(Wire::audio(Port::new(key, out), speaker))
                .expect("a wire");
            controls
        })
        .collect();
    graph.commit().expect("a commit");

    let mut now = 0;
    let start = Instant::now();
    let (mut rendering, mut reading) = (Duration::ZERO, Duration::ZERO);
    let mut failures = 0;
    // A second to read and, where they play, to get going.
    let warm = RATE;
    while now < warm + MEASURED_SECONDS * RATE {
        let due = Duration::from_secs_f64(now as f64 / RATE as f64);
        std::thread::sleep(due.saturating_sub(start.elapsed()));
        if design != "idle" && now == warm / 2 / BLOCK * BLOCK {
            let play = Command::Play { at: At::NextBlock };
            transport
                .command(play, Frame::new(now as u64))
                .expect("a play");
        }
        let timed = Instant::now();
        renderer.render(Samples::new(BLOCK), |_, _, _| {});
        let rendered = timed.elapsed();
        let timed = Instant::now();
        work_queue.run_for(Duration::from_millis(5), |_, _| failures += 1);
        if now >= warm {
            rendering += rendered;
            reading += timed.elapsed();
        }
        now += BLOCK;
        transport.advance(Frame::new(now as u64));
    }

    let a_second = |time: Duration| time.as_secs_f64() * 1e3 / MEASURED_SECONDS as f64;
    let held: usize = clips.iter().map(|controls| controls.memory_used()).sum();
    let not_loaded: usize = clips
        .iter()
        .map(|controls| controls.losses().not_loaded.get())
        .sum();
    println!(
        "{CLIPS} {design} clips: {:.2} ms of each second rendering, {:.2} ms reading; \
         {:.1} MiB of pages, {:.1} MiB resident; {failures} failures, {not_loaded} frames not loaded",
        a_second(rendering),
        a_second(reading),
        held as f64 / 1_048_576.0,
        resident_mib() - before,
    );
}
