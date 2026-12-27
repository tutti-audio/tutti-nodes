//! Playing, moving and failing clips, on the public API alone. Nothing is heard: the output goes
//! into a buffer, which the program looks at.
//!
//! Two clips play: one of audio in memory and one streamed from a source that stands for a file.
//! A thread serves the graph's work queue, which is all that reading needs. The program then moves
//! a clip while it plays, has the file fail, hears of it from the queue, and has it opened again.
//!
//! The blocks are rendered at the pace a device would ask for them.
//!
//! `cargo run -p tutti-nodes-clip --example play`

use std::error::Error;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};
use tutti_buffers::{AudioBuf, ChannelMap, InterleavedMut, MaxBlock, SignalSpec};
use tutti_graph::{Graph, NodeKey, Port, Renderer, Wire};
use tutti_graph_node::{AudioInput, Node};
use tutti_nodes_clip::tutti_nodes_stream::{ClipSource, MemorySource};
use tutti_nodes_clip::{Clip, ClipConfig, ClipSound, TransportPublisher};
use tutti_tempo::TempoMap;
use tutti_timeline::{At, Command, Transport};
use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};

const RATE: usize = 48_000;
const BLOCK: usize = 512;
/// The frames of a beat at 120 BPM.
const BEAT: usize = 24_000;

/// A file that can be made to fail, standing for a disk that goes away.
struct FailableFile {
    audio: MemorySource<f32>,
    is_disk_gone: Arc<AtomicBool>,
}

impl ClipSource<f32> for FailableFile {
    type Error = io::Error;

    fn spec(&self) -> SignalSpec {
        ClipSource::<f32>::spec(&self.audio)
    }

    fn frames(&self) -> Samples {
        ClipSource::<f32>::frames(&self.audio)
    }

    fn position(&self) -> Frame {
        ClipSource::<f32>::position(&self.audio)
    }

    fn seek(&mut self, frame: Frame) -> io::Result<()> {
        ClipSource::<f32>::seek(&mut self.audio, frame).map_err(io::Error::other)
    }

    fn read(&mut self, out: InterleavedMut<'_, f32>) -> io::Result<Samples> {
        if self.is_disk_gone.load(Ordering::Relaxed) {
            return Err(io::Error::other("the disk is gone"));
        }
        self.audio.read(out).map_err(io::Error::other)
    }
}

/// `seconds` of one level.
fn constant_audio(level: f32, seconds: usize) -> Arc<AudioBuf<f32>> {
    let samples = vec![level; seconds * RATE];
    Arc::new(AudioBuf::from_mono(SampleRate::HZ_48000, &samples))
}

/// The graph, and what stands for the device that asks it for blocks.
struct PacedGraph {
    graph: Graph<f32>,
    renderer: Renderer<f32>,
    speaker: Port<AudioInput>,
    /// The frames rendered.
    frames_rendered: usize,
    started: Instant,
}

impl PacedGraph {
    fn add_clip(&mut self, key: u64, node: impl Node<f32> + 'static) -> Result<(), Box<dyn Error>> {
        let key = NodeKey::new(key);
        let declaration = self.graph.add(key, node).map_err(|e| e.to_string())?;
        let [out] = declaration.audio_outputs().indices()?;
        self.graph
            .connect(Wire::audio(Port::new(key, out), self.speaker))?;
        Ok(())
    }

    /// Renders one block when its time comes, and returns its last sample.
    fn render_block(&mut self) -> f32 {
        let due = Duration::from_secs_f64(self.frames_rendered as f64 / RATE as f64);
        thread::sleep(due.saturating_sub(self.started.elapsed()));
        let mut last = 0.0;
        self.renderer.render(Samples::new(BLOCK), |_, _, planes| {
            last = planes.plane(0)[BLOCK - 1];
        });
        self.frames_rendered += BLOCK;
        self.graph.reclaim();
        last
    }

    fn render_seconds(&mut self, seconds: f64) -> f32 {
        let blocks = (seconds * RATE as f64 / BLOCK as f64).ceil() as usize;
        (0..blocks).fold(0.0, |_, _| self.render_block())
    }

    fn frame(&self) -> Frame {
        Frame::new(self.frames_rendered as u64)
    }
}

/// What the program saw: the level of the output at each step, and what was reported.
#[derive(Debug)]
pub(crate) struct OutputLevels {
    both_playing: f32,
    moved_away: f32,
    moved_back: f32,
    after_file_failed: f32,
    after_retry: f32,
    reports: Vec<String>,
}

pub(crate) fn play() -> Result<OutputLevels, Box<dyn Error>> {
    let parts = Graph::<f32>::builder()
        .max_block(MaxBlock::new(Samples::new(BLOCK)).ok_or("a block")?)
        .build()?;
    let mut graph = parts.graph;
    let speaker = graph.add_output(NodeKey::new(0), ChannelMap::MONO)?;
    let mut device = PacedGraph {
        graph,
        renderer: parts.renderer,
        speaker,
        frames_rendered: 0,
        started: Instant::now(),
    };

    // The reading of every clip, on a thread of the program's.
    let (report, reported) = mpsc::channel();
    let work_queue = parts.work_queue;
    let serving = work_queue.clone();
    let server = thread::spawn(move || {
        serving.run(|key, error| {
            let key = key.map(NodeKey::get);
            let name = error.name().unwrap_or("?").to_owned();
            let _ = report.send(format!("node {key:?}, {name}: {error}"));
        });
    });

    let mut transport = TransportPublisher::new(Transport::new(
        TempoMap::constant(Bpm::new(120.0).ok_or("a tempo")?),
        Default::default(),
        SampleRate::HZ_48000,
        Samples::new(BLOCK),
    ));

    // One clip of audio in memory, and one of a file, both from beat 0.
    let (memory, memory_controls) = Clip::new(
        &transport,
        ClipConfig::new(constant_audio(0.25, 20), Beat::ZERO),
    )?;
    let is_gone = Arc::new(AtomicBool::new(false));
    let (audio, gone) = (constant_audio(0.5, 20), Arc::clone(&is_gone));
    let file = ClipSound::streamed(move || {
        Ok::<_, io::Error>(FailableFile {
            audio: MemorySource::new(Arc::clone(&audio)),
            is_disk_gone: Arc::clone(&gone),
        })
    })?
    .with_name("strings.wav");
    let (streamed, file_controls) = Clip::new(&transport, ClipConfig::new(file, Beat::ZERO))?;
    device.add_clip(1, memory)?;
    device.add_clip(2, streamed)?;
    device.graph.commit()?;

    // Roll once both have read what they start with.
    while !(memory_controls.is_ready() && file_controls.is_ready()) {
        device.render_block();
    }
    transport.command(Command::Play { at: At::NextBlock }, device.frame())?;
    let both = device.render_seconds(0.2);

    // Move the clip in memory 20 beats on, and back.
    let config = memory_controls.config();
    let mut away = config.clone();
    away.start = Beat::new((device.frames_rendered / BEAT) as f64 + 20.0);
    memory_controls.set(away)?;
    let moved_away = device.render_seconds(0.2);
    memory_controls.set(config)?;
    let moved_back = device.render_seconds(0.2);

    // The disk goes away: the streamed clip plays what it had read, then nothing.
    is_gone.store(true, Ordering::Relaxed);
    while file_controls.fault().is_none() {
        device.render_block();
    }
    let file_gone = device.render_seconds(3.0);

    // It is back, and the clip is told to open it again.
    is_gone.store(false, Ordering::Relaxed);
    file_controls.retry();
    let opened_again = device.render_seconds(0.5);

    transport.advance(device.frame());
    work_queue.close();
    server.join().map_err(|_| "the reading panicked")?;
    Ok(OutputLevels {
        both_playing: both,
        moved_away,
        moved_back,
        after_file_failed: file_gone,
        after_retry: opened_again,
        reports: reported.try_iter().collect(),
    })
}

fn main() -> Result<(), Box<dyn Error>> {
    let seen = play()?;
    println!("both clips:        {}", seen.both_playing);
    println!("one moved away:    {}", seen.moved_away);
    println!("and back:          {}", seen.moved_back);
    println!("the file gone:     {}", seen.after_file_failed);
    println!("opened again:      {}", seen.after_retry);
    for report in &seen.reports {
        println!("reported: {report}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clips_play_move_fail_and_play_again() {
        let seen = play().expect("a run");
        let levels = [
            seen.both_playing,
            seen.moved_away,
            seen.moved_back,
            seen.after_file_failed,
            seen.after_retry,
        ];
        assert_eq!(levels, [0.75, 0.5, 0.75, 0.25, 0.75], "{seen:?}");
        assert_eq!(seen.reports.len(), 1, "{seen:?}");
        assert!(
            seen.reports[0].starts_with("node Some(2), strings.wav: ")
                && seen.reports[0].ends_with("the disk is gone"),
            "{seen:?}"
        );
    }
}
