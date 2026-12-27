//! What a synced node reads of a `TransportPublisher`'s commands.

use std::convert::Infallible;
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Waker};

use arc_lend::Collector;
use assert_no_alloc::assert_no_alloc;
use tutti_graph_node::tutti_rt_notify::{Listener, Notifiers, Tick};
use tutti_graph_node::{PrepareContext, RenderConfig};
use tutti_music::MeterMap;
use tutti_nodes_control::{SyncedTransport, TransportPublisher};
use tutti_rt_metrics::{SharedCounter, shared_counter};
use tutti_tempo::TempoMap;
use tutti_timeline::{At, Command, CommandResult, StopMode, Transport};
use tutti_units::{Beat, Bpm, Frame, Losses, SampleRate, Samples};

const BLOCK: u64 = 512;

/// Commits a graph of `latency` frames that takes nothing, with `reachable` the first frame not
/// rendered.
fn change_latency(transport: &mut TransportPublisher, latency: usize, reachable: u64) {
    let reachable = || Frame::new(reachable);
    let commit = || Ok::<(), Infallible>(());
    transport
        .change_latency(Samples::new(latency), reachable, commit)
        .unwrap();
}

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
    change_latency(&mut rig.transport, 100, 0);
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
        rig.transport.position_at(Frame::new(96_000)).unwrap().beat,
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
    change_latency(&mut rig.transport, 100, 0);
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

fn play(at: At) -> Command {
    Command::Play { at }
}

/// Play waits, then a change of the graph moves what every node computes further ahead: without
/// the move, a node of the new graph has passed the play's frame and starts late.
#[test]
fn a_longer_latency_moves_the_commands_that_wait() {
    let mut rig = Rig::new();
    let at = Frame::new(BLOCK);
    rig.transport.command(play(At::NextBlock), at).unwrap();
    change_latency(&mut rig.transport, 600, BLOCK);
    assert_eq!(rig.transport.latency(), Samples::new(600));
    let start = BLOCK + 600;
    assert_eq!(rig.transport.deadline(), Some(Frame::new(start)));
    assert_eq!(
        rig.block(BLOCK, [BLOCK, start - 1, start]),
        [false, false, true]
    );
    assert_eq!(rig.losses.get(), Losses::ZERO);
}

/// Until a block of the new graph is rendered, the old one is as far ahead as it was.
#[test]
fn a_shorter_latency_counts_once_a_block_of_the_new_graph_is_rendered() {
    let mut transport = TransportPublisher::new(stopped());
    change_latency(&mut transport, 600, 0);
    transport.advance(Frame::new(BLOCK));
    change_latency(&mut transport, 0, BLOCK);
    assert_eq!(transport.latency(), Samples::new(600));
    transport.advance(Frame::new(BLOCK));
    assert_eq!(
        transport.latency(),
        Samples::new(600),
        "nothing was rendered"
    );
    transport
        .command(play(At::NextBlock), Frame::new(BLOCK))
        .unwrap();
    assert_eq!(transport.deadline(), Some(Frame::new(BLOCK + 600)));
    transport.advance(Frame::new(2 * BLOCK));
    assert_eq!(transport.latency(), Samples::ZERO);
}

/// Each way of saying that a later frame is reached ends the old latency.
#[test]
fn any_call_with_a_later_frame_ends_the_old_latency() {
    let later = Frame::new(2 * BLOCK);
    let calls: [fn(&mut TransportPublisher, Frame); 4] = [
        |transport, frame| transport.advance(frame),
        |transport, frame| {
            transport.command(play(At::NextBar), frame).unwrap();
        },
        |transport, frame| {
            let _ = transport.cancel_if(frame, |_, _| false);
        },
        |transport, frame| transport.update(frame, |_, _| {}),
    ];
    for call in calls {
        let mut transport = TransportPublisher::new(stopped());
        change_latency(&mut transport, 600, 0);
        change_latency(&mut transport, 0, BLOCK);
        call(&mut transport, later);
        assert_eq!(transport.latency(), Samples::ZERO);
    }
}

#[test]
fn a_commit_that_fails_leaves_the_latency_as_it_was() {
    let mut transport = TransportPublisher::new(stopped());
    change_latency(&mut transport, 100, 0);
    let refused = transport.change_latency(
        Samples::new(600),
        || Frame::new(BLOCK),
        || Err::<(), _>("in flight"),
    );
    assert_eq!(refused, Err("in flight"));
    // What was moved for it stays so until a block has been rendered.
    assert_eq!(transport.latency(), Samples::new(600));
    transport.advance(Frame::new(2 * BLOCK));
    assert_eq!(transport.latency(), Samples::new(100));
}

/// Two changes before a block is rendered: the longest counts until the last one runs.
#[test]
fn of_two_changes_the_last_one_counts_in_the_end() {
    let mut transport = TransportPublisher::new(stopped());
    change_latency(&mut transport, 600, 0);
    change_latency(&mut transport, 100, BLOCK);
    change_latency(&mut transport, 300, BLOCK);
    assert_eq!(transport.latency(), Samples::new(600));
    transport.advance(Frame::new(2 * BLOCK));
    assert_eq!(transport.latency(), Samples::new(300));
}

#[test]
fn position_at_answers_from_what_played() {
    let mut transport = TransportPublisher::new(stopped());
    transport.command(play(At::NextBlock), Frame::ZERO).unwrap();
    transport.advance(Frame::ZERO);
    let seek = Command::Seek {
        to: Beat::new(64.0),
        at: At::NextBlock,
    };
    transport.command(seek, Frame::new(48_000)).unwrap();
    transport.advance(Frame::new(48_000));
    let beat = |frame| transport.position_at(Frame::new(frame)).map(|p| p.beat);
    assert_eq!(beat(24_000), Some(Beat::new(1.0)));
    assert_eq!(beat(48_000), Some(Beat::new(64.0)));
    // Longer ago than is kept.
    transport.advance(Frame::new(48_000 * 62));
    assert_eq!(transport.position_at(Frame::new(24_000)), None);
}

/// Listens as the background work of a node does.
struct Ear {
    tick: Tick,
    listener: Listener,
}

impl Ear {
    fn was_notified(&mut self) -> bool {
        self.tick.run_once(std::time::Duration::ZERO);
        let mut cx = Context::from_waker(Waker::noop());
        pin!(self.listener.notified()).poll(&mut cx).is_ready()
    }
}

/// A node that reads the transport asks for nothing: its work is notified of each change.
#[test]
fn the_work_of_a_node_that_reads_the_transport_is_notified_after_a_command() {
    let mut transport = TransportPublisher::new(stopped());
    let (config, mut collector) = (RenderConfig::default(), Collector::new());
    let (mut ears, mut prepared) = (Vec::new(), Vec::new());
    for how in 0..3 {
        let (notifiers, tick) = Notifiers::new();
        let handle = notifiers.handle();
        let mut cx = PrepareContext::new(&config, &mut collector).with_notifiers(&handle);
        match how {
            0 => {
                let (counter, _) = shared_counter();
                prepared.push(SyncedTransport::new(&transport, counter, &mut cx).unwrap());
            }
            1 => drop(transport.published().reader(&mut cx)),
            _ => transport.published().add_change_notifier(cx.notifier()),
        }
        let (_, listener) = cx.into_notifier().expect("it was registered");
        let tick = tick.expect("a thread can wait here");
        ears.push((Ear { tick, listener }, notifiers));
    }
    let heard = |ears: &mut Vec<(Ear, Notifiers)>| {
        ears.iter_mut()
            .map(|(ear, _)| ear.was_notified())
            .collect::<Vec<_>>()
    };
    assert_eq!(heard(&mut ears), [false; 3]);
    let id = transport.command(play(At::NextBar), Frame::ZERO).unwrap();
    assert_eq!(heard(&mut ears), [true; 3], "a command");
    let _ = transport.cancel_if(Frame::ZERO, |given, _| given == id);
    assert_eq!(heard(&mut ears), [true; 3], "a cancel");
    transport.update(Frame::ZERO, |machine, from| {
        machine.command(play(At::NextBlock), from).unwrap();
    });
    assert_eq!(heard(&mut ears), [true; 3], "an update");
    transport.update(Frame::ZERO, |_, _| {});
    assert_eq!(heard(&mut ears), [false; 3], "nothing changed");
    change_latency(&mut transport, 600, 0);
    assert_eq!(
        heard(&mut ears),
        [true; 3],
        "a command that waits was moved"
    );
    // A node that is gone is forgotten, and the others are still told.
    let (ear, _set) = ears.remove(0);
    drop(ear);
    let seek = Command::Seek {
        to: Beat::new(8.0),
        at: At::NextBlock,
    };
    transport.command(seek, Frame::ZERO).unwrap();
    assert_eq!(heard(&mut ears), [true; 2]);
}

/// What `update` changes in the machine reaches the nodes, with the latency in the frame.
#[test]
fn update_publishes_what_it_changed() {
    let mut rig = Rig::new();
    change_latency(&mut rig.transport, 100, 0);
    let from = rig.transport.update(Frame::new(BLOCK), |machine, from| {
        machine.command(play(At::NextBlock), from).unwrap();
        from
    });
    assert_eq!(from, Frame::new(BLOCK + 100));
    assert_eq!(rig.block(BLOCK, [BLOCK + 99, BLOCK + 100]), [false, true]);
    assert_eq!(rig.transport.machine().pending(), 1);
}
