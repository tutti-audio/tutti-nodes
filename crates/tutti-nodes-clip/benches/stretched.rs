//! What stretched streamed clips cost a block, and what one holds.
//!
//! `cargo bench -p tutti-nodes-clip --features fft --bench stretched -- <speed> <offsets> [clips]`
//! renders `clips` stereo clips, 32 unless given, at `speed` in blocks of 64 frames on one thread,
//! their transients kept and their hop offsets `spread` or `equal`. They all start on one beat
//! while the transport rolls, so their pages come in together and their primings fall in the
//! same blocks: it reports the blocks from a lookahead before that beat, which hold the
//! primings, the blocks about the beat,
//! those from a second after it, and the resident memory a clip adds.
//! `plain` in place of the offsets renders as many [`StreamedClip`]s, to compare. `seek` after
//! the count goes on to seek the rolling transport 200 times, half a second apart, by a
//! [`Machine`]'s commands as an app does, and reports the blocks that hear of a seek and the 100
//! after each. `queued` in its place queues each seek 8 192 frames ahead, and `loop` loops two
//! beats of the clips for as many wraps: each reports the blocks before a jump, which hold the
//! priming for it, the blocks of the jumps and the 100 after each. `memory` after any of the three
//! renders [`StretchedClip`]s of the take in memory, which have their audio wherever they are
//! moved to.

use arc_lend::Publisher;
use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;
use tutti_buffers::{AudioBuf, ChannelCount, ChannelMap, MaxBlock, Planes};
use tutti_dsp_sample::{ReadRate, SampleLayout};
use tutti_graph::{Graph, NodeKey, Port, Wire};
use tutti_graph_node::RenderConfig;
use tutti_nodes_clip::tutti_dsp_stft::HopOffset;
use tutti_nodes_clip::tutti_nodes_stream::MemorySource;
use tutti_nodes_clip::{
    ClipAudio, ClipFeeder, ClipValue, Filled, StreamCapacity, StreamedClip, StretchedClip,
    StretchedClipValue, StretchedStreamedClip, VocoderSettings,
};
use tutti_tempo::TempoMap;
use tutti_timeline::{
    At, Command, LoopRegion, Machine, Playback, SecondsPerSecond, Segment, TimeMap, Transport,
};
use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples, Seconds};

const RATE: usize = 48_000;
const BLOCK: usize = 64;
/// Frames well past a lead: from a lookahead before the start, every priming is done in these.
const PRIMING: usize = 8_192;
/// The frame the clips start on.
const START: usize = 2 * RATE;
/// The frames of the source: 40 s, which 8 s of output at a speed of 4 does not run out of.
const FRAMES: usize = 40 * RATE;

/// A tone, noise and a hit each quarter second.
fn source() -> Arc<AudioBuf<f32>> {
    let mut seed = 1u32;
    let mut samples = vec![0.0f32; 2 * FRAMES];
    for n in 0..FRAMES {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let noise = seed as f32 / u32::MAX as f32 - 0.5;
        let since = n % (RATE / 4);
        let hit = if since < 2_000 {
            noise * (1.0 - since as f32 / 2_000.0)
        } else {
            0.0
        };
        let x = 0.2 * (n as f32 * 0.0577).sin() + 0.6 * hit;
        (samples[n], samples[FRAMES + n]) = (x, 0.8 * x);
    }
    Arc::new(AudioBuf::from_planes(
        SampleRate::HZ_48000,
        Planes::new(&samples, ChannelCount::STEREO).expect("planes"),
    ))
}

/// The resident memory of this process, in KiB.
fn resident() -> f64 {
    std::fs::read_to_string("/proc/self/status")
        .expect("the status of a Linux process")
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|kib| kib.parse().ok())
        .expect("a resident size")
}

/// The median, the 99th percentile and the most of `times`, in microseconds.
fn spread(times: &mut [u64]) -> String {
    times.sort_unstable();
    let at = |part: f64| times[((times.len() - 1) as f64 * part) as usize] as f64 / 1_000.0;
    format!(
        "median {:.0} p99 {:.0} max {:.0} us",
        at(0.5),
        at(0.99),
        at(1.0)
    )
}

type Feeder = ClipFeeder<f32, MemorySource<f32>>;

fn main() {
    let args: Vec<String> = std::env::args()
        .skip(1)
        .filter(|arg| !arg.starts_with("--"))
        .collect();
    let (speed, offsets, clips) = match args.as_slice() {
        [speed, offsets] => (speed, offsets.as_str(), 32),
        [speed, offsets, clips, ..] => (
            speed,
            offsets.as_str(),
            clips.parse().expect("a number of clips"),
        ),
        // Without a speed there is nothing to measure, as when a build runs every bench.
        _ => return,
    };
    let jumps = args.get(3).map(String::as_str);
    let seeks = matches!(jumps, Some("seek" | "queued" | "loop"));
    // The blocks a jump is known ahead of it.
    let notice = match jumps {
        Some("seek") => 0,
        _ => 8_192 / BLOCK,
    };
    let memory = args.get(4).is_some_and(|arg| arg == "memory");
    let speed: f64 = speed.parse().expect("a speed");
    let plain = offsets == "plain";

    let take = source();
    let parts = Graph::<f32>::builder()
        .max_block(MaxBlock::new(Samples::new(BLOCK)).expect("a block"))
        .workers(0)
        .build()
        .expect("a graph");
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);
    let speaker = graph
        .add_output(NodeKey::new(0), ChannelMap::STEREO)
        .expect("an output");
    let transport = Transport::new(
        TempoMap::constant(Bpm::new(120.0).expect("a tempo")),
        Default::default(),
        SampleRate::HZ_48000,
        Samples::new(BLOCK),
    )
    .with_playback(Playback::Playing {
        since: Frame::ZERO,
        from: Beat::ZERO,
    })
    .expect("a beat");
    let mut machine = Machine::new(transport.clone());
    let transport = Publisher::new(transport);
    let map = TimeMap::<Seconds>::new([Segment {
        start: Seconds::new(0.0),
        source: Seconds::new(0.0),
        slope: SecondsPerSecond::new(speed).expect("a speed"),
    }])
    .expect("a map");
    let layout = SampleLayout::new(Samples::new(FRAMES)).expect("a layout");
    let start = Beat::new(2.0 * (START / RATE) as f64);
    let capacity = StreamCapacity {
        max_speed: ReadRate::clamped(speed.max(2.0)),
        ..StreamCapacity::default()
    };
    let config = RenderConfig::default();

    let before = resident();
    let mut feeders: Vec<Feeder> = Vec::new();
    // Each clip's frames missing and primings late, which keeps its handle too.
    let mut handles: Vec<Box<dyn Fn() -> (u64, u64)>> = Vec::new();
    for index in 0..clips {
        let key = NodeKey::new(1 + u64::from(index));
        let source = MemorySource::new(Arc::clone(&take));
        let declaration = if memory {
            let offset = if offsets == "equal" { 0 } else { index };
            let (node, mut handle) = StretchedClip::<f32>::new(
                &config,
                ChannelMap::STEREO,
                &transport,
                VocoderSettings::new(HopOffset::spread(offset)),
            );
            let audio = ClipAudio::Float(Arc::clone(&take));
            let value = StretchedClipValue::new(audio, layout, start).with_map(map.clone());
            handle.set(value).expect("a value");
            handles.push(Box::new(move || {
                (0, handle.readings.late_primings.get().lost)
            }));
            graph.add(key, node).map_err(|error| error.to_string())
        } else if plain {
            let (node, mut handle, feeder) =
                StreamedClip::<f32>::new(&config, ChannelMap::STEREO, &transport, source, capacity)
                    .expect("a clip");
            let value = ClipValue::streamed(layout, start).with_map(map.clone());
            handle.set(value).expect("a value");
            feeders.push(feeder);
            handles.push(Box::new(move || (handle.readings.missing.get().lost, 0)));
            graph.add(key, node).map_err(|error| error.to_string())
        } else {
            let offset = if offsets == "equal" { 0 } else { index };
            let (node, mut handle, feeder) = StretchedStreamedClip::<f32>::new(
                &config,
                ChannelMap::STEREO,
                &transport,
                source,
                VocoderSettings::new(HopOffset::spread(offset)),
                capacity,
            )
            .expect("a clip");
            let value = StretchedClipValue::streamed(layout, start).with_map(map.clone());
            handle.set(value).expect("a value");
            feeders.push(feeder);
            handles.push(Box::new(move || {
                (
                    handle.readings.missing.get().lost,
                    handle.readings.late_primings.get().lost,
                )
            }));
            graph.add(key, node).map_err(|error| error.to_string())
        }
        .expect("a node");
        let [out] = declaration.audio_outputs().indices().expect("one output");
        graph
            .connect(Wire::audio(Port::new(key, out), speaker))
            .expect("a wire");
    }
    graph.commit().expect("a commit");

    let (mut priming, mut starting, mut steady) = (Vec::new(), Vec::new(), Vec::new());
    for block in 0..8 * RATE / BLOCK {
        // The feeders run about every 10 ms of audio.
        if block % 8 == 0 {
            for feeder in &mut feeders {
                while matches!(feeder.fill().expect("a fill"), Filled::Read { .. }) {}
            }
        }
        let now = Instant::now();
        renderer.render(Samples::new(BLOCK), |_, _, planes| {
            black_box(planes.plane(0)[0]);
        });
        let taken = now.elapsed().as_nanos() as u64;
        let frame = block * BLOCK;
        // A priming waits for its pages, which the feeder asks for a lookahead before the start.
        if (START - RATE - 1_024..START - RATE + PRIMING).contains(&frame) {
            priming.push(taken);
        } else if (START - PRIMING..START + PRIMING).contains(&frame) {
            starting.push(taken);
        } else if frame >= START + RATE {
            steady.push(taken);
        }
    }
    // The blocks before a jump, the block of one, and the 100 after it, about 130 ms.
    let (mut before_one, mut seeked, mut after) = (Vec::new(), Vec::new(), Vec::new());
    let mut last = None;
    if seeks {
        let mut seed = 7u32;
        let first = 8 * RATE / BLOCK;
        // Two beats, a second, at 120 BPM.
        let period = RATE / BLOCK;
        let every = if jumps == Some("loop") {
            period
        } else {
            RATE / 2 / BLOCK
        };
        if jumps == Some("loop") {
            let now = Frame::new((first * BLOCK) as u64);
            // Where playback is, so that it wraps from two beats on.
            let from = machine.transport().position_at(now).beat.get();
            let region = LoopRegion::new(Beat::new(from), Beat::new(from + 2.0)).expect("a region");
            let looped = Command::Loop {
                region: Some(region),
                at: At::NextBlock,
            };
            machine.command(looped, now).expect("a loop");
            if let Some(applied) = machine.advance(now) {
                transport.publish(applied.clone());
            }
        }
        for block in first..first + 200 * every {
            if block % 8 == 0 {
                for feeder in &mut feeders {
                    while matches!(feeder.fill().expect("a fill"), Filled::Read { .. }) {}
                }
            }
            let now = Frame::new((block * BLOCK) as u64);
            if jumps != Some("loop") && block % every == 0 {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                // Half a second to four and a half into the clips.
                let into = 1.0 + 8.0 * f64::from(seed) / f64::from(u32::MAX);
                let due = ((block + notice) * BLOCK) as u64;
                let seek = Command::Seek {
                    to: Beat::new(start.get() + into),
                    at: if notice == 0 {
                        At::NextBlock
                    } else {
                        At::Frame(Frame::new(due))
                    },
                };
                if let Some(queued) = machine.command(seek, now).expect("a seek").transport {
                    transport.publish(queued.clone());
                }
            }
            if let Some(applied) = machine.advance(now) {
                transport.publish(applied.clone());
            }
            // The blocks from the one that holds a jump.
            let since = if jumps == Some("loop") {
                let at = machine
                    .transport()
                    .jumps_between(now, now + Samples::new(BLOCK));
                if at.total() > 0 {
                    last = Some(block);
                }
                last.map(|last| block - last)
            } else {
                (block % every).checked_sub(notice)
            };
            let time = Instant::now();
            renderer.render(Samples::new(BLOCK), |_, _, planes| {
                black_box(planes.plane(0)[0]);
            });
            let taken = time.elapsed().as_nanos() as u64;
            match since {
                Some(0) => seeked.push(taken),
                Some(1..=100) => after.push(taken),
                _ if notice > 0 => before_one.push(taken),
                _ => {}
            }
        }
    }
    println!("speed {speed}, {offsets}, {clips} clips");
    println!("  priming: {}", spread(&mut priming));
    println!("  about the start: {}", spread(&mut starting));
    println!("  steady: {}", spread(&mut steady));
    if seeks {
        if notice > 0 {
            println!("  before a jump: {}", spread(&mut before_one));
        }
        println!("  the block of a jump: {}", spread(&mut seeked));
        println!("  the blocks after a jump: {}", spread(&mut after));
    }
    println!(
        "  resident {:.0} KiB a clip, {} page buffers",
        (resident() - before) / f64::from(clips),
        feeders.iter().map(Feeder::buffers).sum::<usize>()
    );
    let (missing, late) = handles
        .iter()
        .map(|read| read())
        .fold((0, 0), |sum, clip| (sum.0 + clip.0, sum.1 + clip.1));
    println!("  missing {missing} frames, late primings {late}");
}
