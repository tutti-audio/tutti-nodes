//! A synced node under a transport its host dictates: what it reads in each block, what wakes it and
//! what it counts. At 120 BPM and 48 kHz a beat is 24 000 frames.

use arc_lend::Collector;
use assert_no_alloc::assert_no_alloc;
use tutti_graph_node::{PrepareContext, RenderConfig};
use tutti_music::TimeSignature;
use tutti_nodes_control::{HostTransportWriter, SyncedTransport};
use tutti_rt_metrics::{SharedCounter, shared_counter};
use tutti_timeline::{HostPosition, LoopRegion, Transport};
use tutti_units::{Beat, Bpm, Frame, Losses, SampleRate, Samples};

const BLOCK: u64 = 480;

/// A host's transport, and a synced node's reader of it with its count.
fn synced() -> (HostTransportWriter, SyncedTransport, SharedCounter<Losses>) {
    let writer = HostTransportWriter::new(SampleRate::HZ_48000, Samples::new(512));
    let (config, mut collector) = (RenderConfig::default(), Collector::new());
    let mut cx = PrepareContext::new(&config, &mut collector);
    let (counter, losses) = shared_counter();
    let synced = SyncedTransport::new(writer.source(), counter, &mut cx).unwrap();
    (writer, synced, losses)
}

fn playing(beat: f64) -> HostPosition {
    HostPosition {
        playing: true,
        beat: Some(Beat::new(beat)),
        tempo: Bpm::new(120.0),
        ..HostPosition::default()
    }
}

/// The beat the node reads on the first frame of the block of number `block`, `ahead` frames later.
fn beat(synced: &mut SyncedTransport, block: u64, ahead: u64) -> f64 {
    let start = Frame::new(block * BLOCK + ahead);
    synced.read(start..start + Samples::new(BLOCK as usize), |transport| {
        transport.unwrap().position_at(start).beat.get()
    })
}

/// A seek and a new tempo are read in the block they are given for, and none is late.
#[test]
fn a_node_reads_what_the_host_says_in_the_same_block() {
    let (mut host, mut synced, losses) = synced();
    for (block, at) in [(0, 8.0), (1, 8.02), (2, 8.04), (3, 2.0), (4, 2.02)] {
        host.update(Frame::new(block * BLOCK), playing(at));
        let read = beat(&mut synced, block, 0);
        assert!((read - at).abs() < 1e-9, "beat {read} in block {block}");
    }
    let faster = HostPosition {
        tempo: Bpm::new(150.0),
        ..playing(2.04)
    };
    host.update(Frame::new(5 * BLOCK), faster);
    beat(&mut synced, 5, 0);
    let next = beat(&mut synced, 6, 0);
    assert!(
        (next - 2.065).abs() < 1e-9,
        "480 frames at 150 BPM are 0.025 beats"
    );
    assert_eq!(losses.get(), Losses::default());
}

/// Only what changes the transport wakes a node, once: a host that plays on does not.
#[test]
fn a_host_that_plays_on_does_not_wake_a_node() {
    let (mut host, mut synced, _) = synced();
    let frames = Samples::new(BLOCK as usize);
    host.update(Frame::ZERO, playing(0.0));
    assert!(synced.wakes(Frame::ZERO, frames));
    beat(&mut synced, 0, 0);
    for block in 1..10 {
        host.update(Frame::new(block * BLOCK), playing(block as f64 * 0.02));
        assert!(
            !synced.wakes(Frame::new(block * BLOCK), frames),
            "block {block}"
        );
    }
    // A seek, a tempo, a meter, a loop and a stop, each in place but the first.
    let seek = playing(4.0);
    let tempo = HostPosition {
        tempo: Bpm::new(121.0),
        beat: None,
        ..seek
    };
    let meter = HostPosition {
        signature: TimeSignature::from_numbers(3, 4),
        ..tempo
    };
    let looped = HostPosition {
        loop_region: LoopRegion::new(Beat::ZERO, Beat::new(8.0)),
        ..meter
    };
    let stop = HostPosition {
        playing: false,
        ..looped
    };
    for (block, change) in (5..).map(|i| 2 * i).zip([seek, tempo, meter, looped, stop]) {
        host.update(Frame::new(block * BLOCK), change);
        assert!(
            synced.wakes(Frame::new(block * BLOCK), frames),
            "{change:?}"
        );
        beat(&mut synced, block, 0);
        assert!(!synced.wakes(Frame::new((block + 1) * BLOCK), frames));
    }
}

/// A node that latency compensation puts ahead reads on from the last tempo, and learns of a seek
/// after it rendered its frame, which counts as one lost.
#[test]
fn a_node_ahead_of_the_block_takes_a_seek_late_and_counts_it() {
    let (mut host, mut synced, losses) = synced();
    let ahead = 240;
    host.update(Frame::ZERO, playing(0.0));
    beat(&mut synced, 0, ahead);
    host.update(Frame::new(BLOCK), playing(0.02));
    let read = beat(&mut synced, 1, ahead);
    assert!(
        (read - 0.03).abs() < 1e-9,
        "720 frames are 0.03 beats, not {read}"
    );
    assert_eq!(losses.get(), Losses::default());

    host.update(Frame::new(2 * BLOCK), playing(6.0));
    let read = beat(&mut synced, 2, ahead);
    assert!(
        (read - 6.01).abs() < 1e-9,
        "240 frames after beat 6, not {read}"
    );
    assert_eq!(losses.get(), Losses::lost(1));
}

/// A graph at another rate refuses the source when the node is prepared.
#[test]
fn a_host_transport_of_another_rate_is_refused() {
    let writer = HostTransportWriter::new(SampleRate::HZ_44100, Samples::new(512));
    let (config, mut collector) = (RenderConfig::default(), Collector::new());
    let mut cx = PrepareContext::new(&config, &mut collector);
    let error = SyncedTransport::new(writer.source(), shared_counter().0, &mut cx).unwrap_err();
    assert_eq!(error.transport, SampleRate::HZ_44100);
}

/// Two readers of one host read equal transports, in whichever block each was called last.
#[test]
fn a_reader_that_missed_blocks_catches_up() {
    let writer = HostTransportWriter::new(SampleRate::HZ_48000, Samples::new(512));
    let (config, mut collector) = (RenderConfig::default(), Collector::new());
    let mut cx = PrepareContext::new(&config, &mut collector);
    let [mut often, mut seldom] = [(); 2]
        .map(|()| SyncedTransport::new(writer.source(), shared_counter().0, &mut cx).unwrap());
    let mut host = writer;
    let whole = |synced: &mut SyncedTransport, block: u64| -> Transport {
        let start = Frame::new(block * BLOCK);
        synced.read(start..start + Samples::new(1), |t| t.unwrap().clone())
    };
    for block in 0..20 {
        host.update(Frame::new(block * BLOCK), playing((block * block) as f64));
        whole(&mut often, block);
    }
    assert_eq!(whole(&mut often, 19), whole(&mut seldom, 19));
}

/// What the audio thread does in a block allocates nothing.
#[test]
fn following_a_host_allocates_nothing() {
    let (mut host, mut synced, _) = synced();
    let mut read = 0.0;
    assert_no_alloc(|| {
        for block in 0..50 {
            let position = HostPosition {
                tempo: Bpm::new(100.0 + block as f64),
                bar_start: Some(Beat::new((block % 3) as f64)),
                ..playing((block % 7) as f64)
            };
            host.update(Frame::new(block * BLOCK), position);
            synced.wakes(Frame::new(block * BLOCK), Samples::new(BLOCK as usize));
            read += beat(&mut synced, block, 0);
        }
    });
    assert!(read > 100.0, "the beats are read: {read}");
}
