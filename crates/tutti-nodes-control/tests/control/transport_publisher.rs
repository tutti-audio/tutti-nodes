//! What a synced node reads of a `TransportPublisher`'s commands.

use arc_lend::Collector;
use assert_no_alloc::assert_no_alloc;
use tutti_graph_node::{PrepareContext, RenderConfig};
use tutti_music::MeterMap;
use tutti_nodes_control::{SyncedTransport, TransportPublisher};
use tutti_rt_metrics::{SharedCounter, shared_counter};
use tutti_tempo::TempoMap;
use tutti_timeline::{At, Command, CommandResult, StopMode, Transport};
use tutti_units::{Beat, Bpm, Frame, Losses, SampleRate, Samples};

const BLOCK: u64 = 512;

fn stopped() -> Transport {
    let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    let max_block = Samples::new(BLOCK as usize);
    Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, max_block)
}

/// A publisher and one synced node, which is prepared once.
struct Rig {
    transport: TransportPublisher,
    node: SyncedTransport,
    losses: SharedCounter<Losses>,
    _collector: Collector,
}

impl Rig {
    fn new() -> Self {
        let transport = TransportPublisher::new(stopped());
        let (config, mut collector) = (RenderConfig::default(), Collector::new());
        let mut cx = PrepareContext::new(&config, &mut collector);
        let (counter, losses) = shared_counter();
        let node = SyncedTransport::new(&transport, counter, &mut cx).unwrap();
        Self {
            transport,
            node,
            losses,
            _collector: collector,
        }
    }

    /// The node computes the block from `first`, and gives whether the song plays on each of
    /// `frames`.
    fn block<const N: usize>(&mut self, first: u64, frames: [u64; N]) -> [bool; N] {
        let block = Frame::new(first)..Frame::new(first + BLOCK);
        assert_no_alloc(|| {
            self.node.read(block, |transport| {
                let transport = transport.expect("the graph's rate");
                frames.map(|frame| {
                    let frame = Frame::new(frame);
                    transport.at(frame).roll_frame().is_some()
                })
            })
        })
    }
}

#[test]
fn a_command_reaches_a_synced_node_without_another_call() {
    let mut rig = Rig::new();
    assert_eq!(rig.block(0, [511]), [false]);
    let play = Command::Play { at: At::NextBlock };
    rig.transport.command(play, Frame::new(BLOCK)).unwrap();
    assert!(rig.node.wakes(Frame::new(BLOCK), Samples::new(1)));
    assert_eq!(rig.block(BLOCK, [BLOCK]), [true]);
    assert_eq!(rig.losses.get(), Losses::ZERO);
}

#[test]
fn latency_moves_the_first_frame_a_command_can_reach() {
    let mut rig = Rig::new();
    rig.transport.set_latency(Samples::new(100));
    let play = Command::Play { at: At::NextBlock };
    rig.transport.command(play, Frame::ZERO).unwrap();
    assert_eq!(rig.block(0, [99, 100]), [false, true]);
}

#[test]
fn a_queued_command_is_ended_and_published_by_advance() {
    let mut rig = Rig::new();
    let play = Command::Play { at: At::NextBlock };
    rig.transport.command(play, Frame::ZERO).unwrap();
    rig.block(0, []);
    rig.transport.advance(Frame::new(BLOCK));
    assert_eq!(rig.transport.finished().len(), 1, "the play");
    // One second in: two beats.
    let stop = Command::Stop {
        at: At::Beat(Beat::new(2.0)),
        mode: StopMode::Pause,
    };
    let id = rig.transport.command(stop, Frame::new(BLOCK)).unwrap();
    assert_eq!(rig.transport.deadline(), Some(Frame::new(48_000)));
    rig.transport.advance(Frame::new(47_999));
    assert!(rig.transport.finished().is_empty());

    rig.transport.advance(Frame::new(48_000));
    let [ended] = rig.transport.finished() else {
        panic!("one command ended");
    };
    assert_eq!(
        (ended.id, ended.result),
        (
            id,
            CommandResult::Applied {
                frame: Frame::new(48_000)
            }
        )
    );
    assert_eq!(rig.transport.deadline(), None);
    assert_eq!(
        rig.transport.position_at(Frame::new(96_000)).beat,
        Beat::new(2.0)
    );
    // What `advance` published is stopped with nothing queued, so frame 0 reads stopped too. What
    // the command published played there, and stopped later.
    assert_eq!(rig.block(48_000, [0]), [false]);
}

/// A tempo change is applied on the machine's own transport only by `advance`: until that is
/// published, a node reads it as queued, and after it as in force.
#[test]
fn what_a_node_reads_follows_each_change_the_machine_returns() {
    let mut rig = Rig::new();
    let map = TempoMap::constant(Bpm::new(60.0).unwrap());
    let tempo = Command::Tempo {
        map,
        at: At::NextBlock,
    };
    rig.transport.command(tempo, Frame::new(BLOCK)).unwrap();
    let bpm = |rig: &mut Rig, first: u64, frame: u64| {
        rig.node
            .read(Frame::new(first)..Frame::new(first + BLOCK), |transport| {
                let frame = Frame::new(frame);
                transport.unwrap().at(frame).position_at(frame).tempo.get()
            })
    };
    assert_eq!(bpm(&mut rig, 0, 0), 120.0);
    assert_eq!(bpm(&mut rig, BLOCK, BLOCK), 60.0);
    rig.transport.advance(Frame::new(BLOCK));
    assert_eq!(bpm(&mut rig, 2 * BLOCK, 0), 60.0);
}

/// A cancelled Play is taken from what a node reads, and one that a node may have rendered stays.
#[test]
fn a_cancelled_change_is_taken_from_what_a_node_reads() {
    let mut rig = Rig::new();
    rig.transport.set_latency(Samples::new(100));
    let play = Command::Play {
        at: At::Frame(Frame::new(2 * BLOCK)),
    };
    let id = rig.transport.command(play, Frame::ZERO).unwrap();
    assert_eq!(rig.block(0, [2 * BLOCK]), [true]);
    // With the latency, a node may have rendered the Play's frame.
    let late = Frame::new(2 * BLOCK - 99);
    assert!(rig.transport.cancel_if(late, |_, _| true).is_empty());

    let cancelled = rig
        .transport
        .cancel_if(Frame::new(BLOCK), |given, _| given == id);
    assert_eq!(cancelled.len(), 1);
    assert_eq!(rig.block(BLOCK, [2 * BLOCK]), [false]);
    assert_eq!(rig.losses.get(), Losses::ZERO);
}
