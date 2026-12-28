//! What a synced node reads of a `TransportPublisher`'s commands.

use std::cell::Cell;
use std::convert::Infallible;
use std::future::Future;
use std::panic::{self, AssertUnwindSafe};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Waker};

use arc_lend::{Collector, Publisher};
use assert_no_alloc::assert_no_alloc;
use tutti_graph_node::tutti_rt_notify::{Listener, Notifiers, Tick};
use tutti_graph_node::{PrepareContext, RenderConfig};
use tutti_music::MeterMap;
use tutti_nodes_control::{
    HostTransportWriter, SyncedTransport, TransportPublisher, TransportSource,
};
use tutti_rt_metrics::{SharedCounter, shared_counter};
use tutti_tempo::TempoMap;
use tutti_timeline::{
    At, Command, CommandResult, HostPosition, LoopRegion, PlayState, StopMode, Transport,
};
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
    // Frame 48000 is the next to be rendered.
    rig.transport.advance(Frame::new(48_000));
    assert!(rig.transport.finished().is_empty());

    rig.transport.advance(Frame::new(48_001));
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
    rig.transport.advance(Frame::new(BLOCK + 1));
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

/// How long after the frames reachable at a commit its graph may render its first frame: the block
/// it is taken in may be the old graph's, and so may the one before that.
const FRAMES_UNTIL_NEW_GRAPH: u64 = 3 * BLOCK;

/// Play waits, then a change of the graph moves what every node computes further ahead: without
/// the move, a node of the new graph has passed the play's frame and starts late.
#[test]
fn a_longer_latency_moves_the_commands_that_wait() {
    let mut rig = Rig::new();
    let at = Frame::new(BLOCK);
    rig.transport.command(play(At::NextBlock), at).unwrap();
    change_latency(&mut rig.transport, 600, BLOCK);
    assert_eq!(rig.transport.latency(), Samples::new(600));
    let start = BLOCK + FRAMES_UNTIL_NEW_GRAPH + 600;
    assert_eq!(rig.transport.deadline(), Some(Frame::new(start)));
    assert_eq!(
        rig.block(BLOCK, [BLOCK, start - 1, start]),
        [false, false, true]
    );
    assert_eq!(rig.losses.get(), Losses::ZERO);
}

/// A command given while the graph with the longer latency may not be rendering yet takes effect
/// once it is.
#[test]
fn a_command_given_right_after_a_longer_latency_waits_for_the_new_graph() {
    let mut transport = TransportPublisher::new(stopped());
    change_latency(&mut transport, 600, BLOCK);
    let now = Frame::new(BLOCK);
    transport.command(play(At::NextBlock), now).unwrap();
    let start = BLOCK + FRAMES_UNTIL_NEW_GRAPH + 600;
    assert_eq!(transport.deadline(), Some(Frame::new(start)));
    // `update` hands out the frame a command can reach, with the latency added and no more.
    let reached = transport.update(now, |_, from| from);
    assert_eq!(reached, Frame::new(BLOCK + 600));
}

/// Commits a graph at the latency there is, with `reachable` rendered, and returns a publisher that
/// has played since before.
fn playing_after_a_patch(reachable: u64) -> TransportPublisher {
    let mut transport = TransportPublisher::new(stopped());
    change_latency(&mut transport, 100, 0);
    transport.command(play(At::NextBlock), Frame::ZERO).unwrap();
    transport.advance(Frame::new(reachable));
    change_latency(&mut transport, 100, reachable);
    transport
}

fn stop(mode: StopMode) -> Command {
    Command::Stop {
        at: At::NextBlock,
        mode,
    }
}

fn seek(to: f64) -> Command {
    Command::Seek {
        to: Beat::new(to),
        at: At::NextBlock,
    }
}

fn tempo_of(bpm: f64) -> TempoMap {
    TempoMap::constant(Bpm::new(bpm).unwrap())
}

fn tempo(bpm: f64) -> Command {
    Command::Tempo {
        map: tempo_of(bpm),
        at: At::NextBlock,
    }
}

/// A loop from beat 0 to `end`, or none.
fn loop_of(end: Option<f64>) -> Command {
    let region = end.and_then(|end| LoopRegion::new(Beat::ZERO, Beat::new(end)));
    Command::Loop {
        region,
        at: At::NextBlock,
    }
}

/// Where the song is and whether it plays, long after all that waits has happened.
fn in_the_end(transport: &mut TransportPublisher) -> (PlayState, Beat) {
    let end = Frame::new(1_000_000);
    transport.advance(end);
    let position = transport.position_at(end).unwrap();
    (position.state, position.beat)
}

/// Every command waits, so that none given later overtakes one that must.
#[test]
fn every_command_right_after_a_commit_waits_for_the_new_graph() {
    let now = 4 * BLOCK;
    let at = At::NextBlock;
    let commands = [
        play(at),
        stop(StopMode::Pause),
        seek(8.0),
        loop_of(Some(4.0)),
        tempo(90.0),
        Command::Meter {
            map: MeterMap::default(),
            at,
        },
    ];
    for command in commands {
        let mut transport = playing_after_a_patch(now);
        transport.command(command.clone(), Frame::new(now)).unwrap();
        let start = now + FRAMES_UNTIL_NEW_GRAPH + 100;
        assert_eq!(transport.deadline(), Some(Frame::new(start)), "{command:?}");
    }
}

#[test]
fn a_seek_right_after_a_commit_waits_for_the_new_graph() {
    let now = 4 * BLOCK;
    let mut transport = playing_after_a_patch(now);
    transport.command(seek(8.0), Frame::new(now)).unwrap();
    let start = now + FRAMES_UNTIL_NEW_GRAPH + 100;
    assert_eq!(transport.deadline(), Some(Frame::new(start)));
}

/// The stop given last stops a Play that still waits for the new graph.
#[test]
fn a_stop_after_a_play_that_waits_for_the_new_graph_cancels_it() {
    let now = Frame::new(BLOCK);
    let mut transport = TransportPublisher::new(stopped());
    change_latency(&mut transport, 0, BLOCK);
    transport.command(play(At::NextBlock), now).unwrap();
    transport.command(stop(StopMode::Pause), now).unwrap();
    assert!(!plays_on(&transport, 10 * BLOCK));
}

/// A Stop does not take effect before a Seek given before it, which would then move the song that
/// the Stop had left at the beat it chose.
#[test]
fn a_stop_after_a_seek_that_waits_for_the_new_graph_does_not_overtake_it() {
    let now = 4 * BLOCK;
    let mut transport = playing_after_a_patch(now);
    transport.command(seek(8.0), Frame::new(now)).unwrap();
    transport
        .command(stop(StopMode::Stop), Frame::new(now))
        .unwrap();
    assert_eq!(in_the_end(&mut transport), (PlayState::Stopped, Beat::ZERO));
}

#[test]
fn a_stop_after_a_cancelled_seek_does_not_overtake_the_seek_before_it() {
    let now = Frame::new(4 * BLOCK);
    let mut transport = playing_after_a_patch(now.get());
    transport.command(seek(8.0), now).unwrap();
    let far = Command::Seek {
        to: Beat::new(9.0),
        at: At::Frame(Frame::new(900_000)),
    };
    let far = transport.command(far, now).unwrap();
    assert_eq!(transport.cancel_if(now, |id, _| id == far).len(), 1);
    transport.command(stop(StopMode::Stop), now).unwrap();
    assert_eq!(in_the_end(&mut transport), (PlayState::Stopped, Beat::ZERO));
}

/// A command held while a longer latency is committed goes to a later frame than it had. One of
/// the same kind given afterwards still comes after it.
#[test]
fn a_command_held_by_a_commit_does_not_beat_a_newer_one() {
    let now = Frame::new(4 * BLOCK);
    let mut transport = TransportPublisher::new(stopped());
    for command in [tempo(90.0), loop_of(Some(4.0))] {
        transport.command(command, now).unwrap();
    }
    change_latency(&mut transport, 600, now.get());
    for command in [tempo(150.0), loop_of(None)] {
        transport.command(command, now).unwrap();
    }
    in_the_end(&mut transport);
    assert_eq!(*transport.transport().tempo_map(), tempo_of(150.0));
    assert_eq!(transport.transport().loop_region(), None);
}

/// The Seek given before the latency dropped was given a later frame than the latency now asks for.
#[test]
fn a_newer_seek_wins_after_the_latency_has_dropped() {
    let mut transport = TransportPublisher::new(stopped());
    change_latency(&mut transport, 600, 0);
    transport.command(play(At::NextBlock), Frame::ZERO).unwrap();
    let now = 48_000;
    transport.advance(Frame::new(now));
    change_latency(&mut transport, 0, now);
    transport.command(seek(8.0), Frame::new(now)).unwrap();
    let later = now + FRAMES_UNTIL_NEW_GRAPH + 1;
    transport.advance(Frame::new(later));
    assert_eq!(transport.latency(), Samples::ZERO);
    transport.command(seek(32.0), Frame::new(later)).unwrap();
    let (_, beat) = in_the_end(&mut transport);
    assert!(
        beat.get() > 32.0 + 39.0,
        "the song plays on from 32: {beat:?}"
    );
}

#[test]
fn a_command_given_after_reachable_went_back_does_not_overtake() {
    let mut transport = TransportPublisher::new(stopped());
    transport.command(tempo(90.0), Frame::new(10_000)).unwrap();
    change_latency(&mut transport, 0, 5_000);
    transport.command(tempo(150.0), Frame::new(5_000)).unwrap();
    assert_eq!(transport.deadline(), Some(Frame::new(10_000)));
    in_the_end(&mut transport);
    assert_eq!(*transport.transport().tempo_map(), tempo_of(150.0));
}

/// `update` hands out the frame a command can reach now. A command given through `command`
/// afterwards is not given an earlier one.
#[test]
fn a_command_does_not_overtake_one_given_through_update() {
    let mut transport = TransportPublisher::new(stopped());
    transport.update(Frame::new(10_000), |machine, from| {
        machine.command(tempo(90.0), from).unwrap().id
    });
    transport.command(tempo(150.0), Frame::new(5_000)).unwrap();
    in_the_end(&mut transport);
    assert_eq!(*transport.transport().tempo_map(), tempo_of(150.0));
}

/// A commit that panicked may have sent the graph, at the latency there was.
#[test]
fn a_play_after_a_panicked_commit_waits_for_the_new_graph() {
    let mut transport = TransportPublisher::new(stopped());
    let now = Frame::new(BLOCK);
    let panicked = panic::catch_unwind(AssertUnwindSafe(|| {
        transport.change_latency(
            Samples::ZERO,
            || now,
            || -> Result<(), ()> { panic!("after the send") },
        )
    }));
    assert!(panicked.is_err());
    transport.command(play(At::NextBlock), now).unwrap();
    let start = BLOCK + FRAMES_UNTIL_NEW_GRAPH;
    assert_eq!(transport.deadline(), Some(Frame::new(start)));
}

/// A bar line that falls before the new graph is sure to compute is passed over: a Play at the
/// next bar then waits a bar more, and a Seek at a beat of a loop a whole loop.
#[test]
fn a_bar_or_a_beat_before_the_new_graph_is_passed_over() {
    // At 120 BPM and 48 kHz a bar of four beats is 96 000 frames.
    let now = Frame::new(95_500);
    let mut transport = TransportPublisher::new(stopped());
    change_latency(&mut transport, 0, now.get());
    transport.command(play(At::NextBar), now).unwrap();
    assert_eq!(transport.deadline(), Some(Frame::new(192_000)));

    let mut transport = TransportPublisher::new(stopped());
    transport.command(play(At::NextBlock), Frame::ZERO).unwrap();
    transport.command(loop_of(Some(8.0)), Frame::ZERO).unwrap();
    transport.advance(now);
    change_latency(&mut transport, 0, now.get());
    let at_beat_4 = Command::Seek {
        to: Beat::ZERO,
        at: At::Beat(Beat::new(4.0)),
    };
    transport.command(at_beat_4, now).unwrap();
    assert_eq!(transport.deadline(), Some(Frame::new(96_000 + 192_000)));
}

/// A publisher whose latency has been lowered from 640 to 80 and then to 0, a frame apart, with
/// no frame rendered during either commit: `now` is where the first of the two was made.
fn lowered_twice(now: u64, play_at: Option<u64>) -> TransportPublisher {
    let mut transport = TransportPublisher::new(stopped());
    change_latency(&mut transport, 640, 0);
    if let Some(at) = play_at {
        let at = At::Frame(Frame::new(at));
        transport.command(play(at), Frame::new(now)).unwrap();
    }
    change_latency(&mut transport, 80, now);
    change_latency(&mut transport, 0, now + 1);
    transport
}

/// The graph of the middle latency may run once the frame of the first is rendered, so its latency
/// counts until the frame of the last is.
#[test]
fn a_latency_in_between_counts_until_the_last_graph_is_sure_to_compute() {
    let now = 10 * BLOCK;
    let mut transport = lowered_twice(now, None);
    for (rendered, latency) in [
        (now + FRAMES_UNTIL_NEW_GRAPH, 640),
        (now + FRAMES_UNTIL_NEW_GRAPH + 1, 80),
        (now + FRAMES_UNTIL_NEW_GRAPH + 1, 80),
        (now + FRAMES_UNTIL_NEW_GRAPH + 2, 0),
    ] {
        transport.advance(Frame::new(rendered));
        assert_eq!(transport.latency(), Samples::new(latency), "at {rendered}");
    }
    let mut transport = lowered_twice(now, None);
    transport.advance(Frame::new(now + FRAMES_UNTIL_NEW_GRAPH + 2));
    assert_eq!(transport.latency(), Samples::ZERO);
}

/// A longer latency than that of the graph committed last moves what waits, also while the latency
/// that counts is longer still.
#[test]
fn a_latency_longer_than_the_last_graph_s_moves_the_commands_that_wait() {
    let now = 10 * BLOCK;
    let mut transport = lowered_twice(now, Some(now + 700));
    change_latency(&mut transport, 40, now + 2);
    let start = now + 2 + FRAMES_UNTIL_NEW_GRAPH + 640;
    assert_eq!(transport.deadline(), Some(Frame::new(start)));
}

/// Once the first of two lower latencies counts, no node that runs has computed further ahead than
/// it, so a command further off than that is still moved by a longer latency.
#[test]
fn a_latency_that_no_longer_counts_keeps_nothing_in_place() {
    let now = 10 * BLOCK;
    let later = now + FRAMES_UNTIL_NEW_GRAPH + 1;
    let mut transport = lowered_twice(now, Some(later + 300));
    transport.advance(Frame::new(later));
    change_latency(&mut transport, 200, later);
    let start = later + FRAMES_UNTIL_NEW_GRAPH + 200;
    assert_eq!(transport.deadline(), Some(Frame::new(start)));
}

/// The publisher cannot tell which graph the renderer runs, and takes a frame rendered after a
/// commit to be of its graph.
#[test]
fn a_frame_rendered_after_a_lower_latency_is_taken_to_be_of_its_graph() {
    let now = 10 * BLOCK;
    let mut transport = TransportPublisher::new(stopped());
    change_latency(&mut transport, 640, 0);
    let at = At::Frame(Frame::new(now + 300));
    transport.command(play(at), Frame::new(now)).unwrap();
    change_latency(&mut transport, 0, now);
    change_latency(&mut transport, 200, now + 1);
    // Moved behind the graph of the last commit, at the latency that still counts.
    let start = now + 1 + FRAMES_UNTIL_NEW_GRAPH + 640;
    assert_eq!(transport.deadline(), Some(Frame::new(start)));
}

/// Each commit sets a frame that its graph is sure to compute, but none moves the frame of a lower
/// latency that waits, so commits that follow each other closer than that do not keep it from
/// counting.
#[test]
fn a_lower_latency_counts_while_commits_keep_it() {
    for gap in [1, BLOCK, FRAMES_UNTIL_NEW_GRAPH] {
        let mut transport = TransportPublisher::new(stopped());
        change_latency(&mut transport, 48_000, 0);
        let mut now = 0;
        while now < 4 * FRAMES_UNTIL_NEW_GRAPH {
            now += gap;
            change_latency(&mut transport, 0, now);
        }
        assert_eq!(transport.latency(), Samples::ZERO, "a commit every {gap}");
    }
}

/// Until a block of the new graph is sure to have been rendered, the old one may be as far ahead as
/// it was.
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
    let start = BLOCK + FRAMES_UNTIL_NEW_GRAPH + 600;
    assert_eq!(transport.deadline(), Some(Frame::new(start)));
    transport.advance(Frame::new(BLOCK + FRAMES_UNTIL_NEW_GRAPH));
    assert_eq!(
        transport.latency(),
        Samples::new(600),
        "the blocks rendered may all be the old graph's"
    );
    transport.advance(Frame::new(2 * BLOCK + FRAMES_UNTIL_NEW_GRAPH));
    assert_eq!(transport.latency(), Samples::ZERO);
}

/// Each way of saying that a later frame is reached ends the old latency.
#[test]
fn any_call_with_a_later_frame_ends_the_old_latency() {
    let later = Frame::new(2 * BLOCK + FRAMES_UNTIL_NEW_GRAPH);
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
    transport.advance(Frame::new(2 * BLOCK + FRAMES_UNTIL_NEW_GRAPH));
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
    for how in 0..2 {
        let (notifiers, tick) = Notifiers::new();
        let handle = notifiers.handle();
        let mut cx = PrepareContext::new(&config, &mut collector).with_notifiers(&handle);
        match how {
            0 => {
                let (counter, _) = shared_counter();
                prepared.push(SyncedTransport::new(&transport, counter, &mut cx).unwrap());
            }
            _ => transport.source().add_change_notifier(cx.notifier()),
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
    assert_eq!(heard(&mut ears), [false; 2]);
    let id = transport.command(play(At::NextBar), Frame::ZERO).unwrap();
    assert_eq!(heard(&mut ears), [true; 2], "a command");
    let _ = transport.cancel_if(Frame::ZERO, |given, _| given == id);
    assert_eq!(heard(&mut ears), [true; 2], "a cancel");
    transport.update(Frame::ZERO, |machine, from| {
        machine.command(play(At::NextBlock), from).unwrap();
    });
    assert_eq!(heard(&mut ears), [true; 2], "an update");
    transport.update(Frame::ZERO, |_, _| {});
    assert_eq!(heard(&mut ears), [false; 2], "nothing changed");
    change_latency(&mut transport, 600, 0);
    assert_eq!(
        heard(&mut ears),
        [true; 2],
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
    assert_eq!(heard(&mut ears), [true]);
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

/// Whether the song plays on `frame` in what a node reads now.
fn plays_on(transport: &TransportPublisher, frame: u64) -> bool {
    let frame = Frame::new(frame);
    let read = transport.source().current();
    matches!(read.at(frame).position_at(frame).state, PlayState::Playing)
}

/// `advance` is late by ten seconds: the Play took effect all the same, and stays.
#[test]
fn a_longer_latency_leaves_a_command_that_took_effect_before_advance_said_so() {
    let mut transport = TransportPublisher::new(stopped());
    transport.command(play(At::NextBlock), Frame::ZERO).unwrap();
    change_latency(&mut transport, 4_800, 480_000);
    assert!(plays_on(&transport, 0));
    let beat = transport.position_at(Frame::new(480_000)).unwrap().beat;
    assert_eq!(beat, Beat::new(20.0));
}

/// The leading node has computed past the Play's frame, which `advance` has not passed.
#[test]
fn a_longer_latency_leaves_a_command_that_a_node_has_computed() {
    let mut transport = TransportPublisher::new(stopped());
    change_latency(&mut transport, 4_800, 0);
    transport.command(play(At::NextBlock), Frame::ZERO).unwrap();
    transport.advance(Frame::new(4_096));
    change_latency(&mut transport, 9_600, 4_096);
    assert!(plays_on(&transport, 4_800));
    assert!(!plays_on(&transport, 4_799));
}

/// Blocks of the new graph are rendered while it is committed: the song starts where that graph
/// computes next.
#[test]
fn blocks_rendered_during_a_commit_do_not_cut_the_start_of_a_song() {
    let mut transport = TransportPublisher::new(stopped());
    transport.command(play(At::NextBlock), Frame::ZERO).unwrap();
    let rendered = Cell::new(0);
    let commit = || {
        rendered.set(3 * BLOCK);
        Ok::<(), Infallible>(())
    };
    let reachable = || Frame::new(rendered.get());
    let committed = transport.change_latency(Samples::new(4_800), reachable, commit);
    committed.unwrap();
    let start = 3 * BLOCK + FRAMES_UNTIL_NEW_GRAPH + 4_800;
    assert!(!plays_on(&transport, start - 1));
    assert!(plays_on(&transport, start));
    assert_eq!(transport.deadline(), Some(Frame::new(start)));
}

/// While the graph is committed the nodes have no Play that the new graph may be past.
#[test]
fn a_command_that_waits_is_kept_from_the_nodes_while_a_longer_latency_is_committed() {
    let mut transport = TransportPublisher::new(stopped());
    transport.command(play(At::NextBlock), Frame::ZERO).unwrap();
    let source = transport.source();
    let commit = || {
        assert!(source.current().next_change().is_none());
        Ok::<(), Infallible>(())
    };
    transport
        .change_latency(Samples::new(600), || Frame::ZERO, commit)
        .unwrap();
    assert!(source.current().next_change().is_some());
}

/// A commit that fails puts the Play back, or starts it as soon as it can if its frame was
/// rendered meanwhile.
#[test]
fn a_commit_that_fails_gives_the_waiting_commands_back() {
    for (during, start) in [(0, BLOCK), (3 * BLOCK, 3 * BLOCK)] {
        let mut transport = TransportPublisher::new(stopped());
        let at = At::Frame(Frame::new(BLOCK));
        transport.command(play(at), Frame::ZERO).unwrap();
        let rendered = Cell::new(0);
        let commit = || {
            rendered.set(during);
            Err::<(), _>("in flight")
        };
        let reachable = || Frame::new(rendered.get());
        let refused = transport.change_latency(Samples::new(4_800), reachable, commit);
        assert_eq!(refused, Err("in flight"));
        assert_eq!(transport.latency(), Samples::ZERO);
        assert!(!plays_on(&transport, start - 1), "{during}");
        assert!(plays_on(&transport, start), "{during}");
    }
}

/// A lower latency that no call has taken yet does not hide that a later one is longer than the
/// graph's.
#[test]
fn a_latency_raised_after_a_lower_one_moves_the_commands_that_wait() {
    let mut transport = TransportPublisher::new(stopped());
    change_latency(&mut transport, 9_600, 0);
    change_latency(&mut transport, 512, 0);
    let at = At::Frame(Frame::new(9_600));
    transport.command(play(at), Frame::ZERO).unwrap();
    // 8000 frames are rendered with no call, and the leading node has computed to 8512.
    change_latency(&mut transport, 4_800, 8_000);
    let start = 12_800 + FRAMES_UNTIL_NEW_GRAPH;
    assert!(!plays_on(&transport, start - 1));
    assert!(plays_on(&transport, start));
}

#[test]
fn the_moves_that_wait_are_counted() {
    let mut transport = TransportPublisher::new(stopped());
    let source = transport.source();
    let seek = |to, frame| Command::Seek {
        to: Beat::new(to),
        at: At::Frame(Frame::new(frame)),
    };
    assert_eq!(source.locates().get(), 0);
    let first = transport.command(seek(8.0, 4_800), Frame::ZERO).unwrap();
    transport.command(seek(4.0, 9_600), Frame::ZERO).unwrap();
    assert_eq!(source.current().locates().get(), 0);
    assert_eq!(source.locates().get(), 2);
    transport.advance(Frame::new(4_801));
    assert_eq!(source.current().locates().get(), 1);
    assert_eq!(source.locates().get(), 2);
    assert!(
        transport
            .cancel_if(Frame::new(4_800), |id, _| id == first)
            .is_empty()
    );
}

fn host_at(beat: f64, playing: bool) -> HostPosition {
    HostPosition {
        playing,
        beat: Some(Beat::new(beat)),
        tempo: Some(Bpm::new(120.0).unwrap()),
        signature: None,
        bar_start: None,
        loop_region: None,
    }
}

/// A host's song is followed as your program's is: its work is notified, and reads it.
#[test]
fn the_work_of_a_node_that_follows_a_host_is_notified_when_it_moves() {
    let mut host = HostTransportWriter::new(SampleRate::HZ_48000, Samples::new(512));
    let source = host.source();
    let (config, mut collector) = (RenderConfig::default(), Collector::new());
    let (mut ears, mut prepared) = (Vec::new(), Vec::new());
    for how in 0..2 {
        let (notifiers, tick) = Notifiers::new();
        let handle = notifiers.handle();
        let mut cx = PrepareContext::new(&config, &mut collector).with_notifiers(&handle);
        if how == 0 {
            let (counter, _) = shared_counter();
            prepared.push(SyncedTransport::new(&source, counter, &mut cx).unwrap());
        } else {
            source.add_change_notifier(cx.notifier());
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
    let position = host_at(4.0, true);
    let changed = assert_no_alloc(|| host.update(Frame::ZERO, position));
    assert!(changed);
    assert_eq!(heard(&mut ears), [true; 2]);
    let now = source.current().position_at(Frame::ZERO);
    assert_eq!((now.state, now.beat), (PlayState::Playing, Beat::new(4.0)));
    // The host is where the transport says it is: nothing to tell.
    assert!(!host.update(Frame::ZERO, position));
    assert_eq!(heard(&mut ears), [false; 2]);
}

#[test]
fn two_sources_are_equal_when_they_give_one_transport() {
    let (one, other) = (
        TransportPublisher::new(stopped()),
        TransportPublisher::new(stopped()),
    );
    assert_eq!(one.source(), TransportSource::from(&one));
    assert_ne!(one.source(), other.source());
    let new_host = || HostTransportWriter::new(SampleRate::HZ_48000, Samples::new(512));
    let (host, another) = (new_host(), new_host());
    assert_eq!(host.source(), host.source().clone());
    assert_eq!(host.source(), TransportSource::from(&host));
    assert_ne!(host.source(), another.source());
    assert_ne!(host.source(), one.source());
}

/// Notifiers are added, on a program's thread, while the host's audio thread moves the song:
/// that thread neither waits nor allocates, and each added one is told of the next move.
#[test]
fn a_host_tells_its_followers_without_allocating_while_more_are_added() {
    let mut host = HostTransportWriter::new(SampleRate::HZ_48000, Samples::new(512));
    let source = host.source();
    let (notifiers, tick) = Notifiers::new();
    let mut tick = tick.expect("a thread can wait here");
    let done = AtomicBool::new(false);
    let mut ears = std::thread::scope(|scope| {
        let adding = scope.spawn(|| {
            let ears: Vec<Listener> = (0..200)
                .map(|_| {
                    let (notifier, listener) = notifiers.notifier();
                    source.add_change_notifier(notifier);
                    listener
                })
                .collect();
            done.store(true, Ordering::Release);
            ears
        });
        let mut beat = 0.0;
        while !done.load(Ordering::Acquire) {
            beat += 1.0;
            let position = host_at(beat, true);
            assert_no_alloc(|| host.update(Frame::ZERO, position));
        }
        adding.join().expect("it added them all")
    });
    let position = host_at(0.5, true);
    assert!(assert_no_alloc(|| host.update(Frame::ZERO, position)));
    tick.run_once(std::time::Duration::ZERO);
    let mut cx = Context::from_waker(Waker::noop());
    for listener in &mut ears {
        assert!(pin!(listener.notified()).poll(&mut cx).is_ready());
    }
}

/// Reads the block of `BLOCK` frames at `first` and gives whether there is a transport to follow,
/// and whether it is new.
fn read_new(node: &mut SyncedTransport, first: u64) -> (bool, bool) {
    let block = Frame::new(first)..Frame::new(first + BLOCK);
    assert_no_alloc(|| node.read_new(block, |transport, is_new| (transport.is_some(), is_new)))
}

fn synced(source: &TransportSource) -> (SyncedTransport, Collector) {
    let (config, mut collector) = (RenderConfig::default(), Collector::new());
    let mut cx = PrepareContext::new(&config, &mut collector);
    let (counter, _) = shared_counter();
    let node = SyncedTransport::new(source, counter, &mut cx).unwrap();
    (node, collector)
}

#[test]
fn a_transport_is_new_on_the_first_read_and_once_after_each_change() {
    let mut transport = TransportPublisher::new(stopped());
    let (mut node, _collector) = synced(&transport.source());
    assert_eq!(read_new(&mut node, 0), (true, true));
    assert_eq!(read_new(&mut node, BLOCK), (true, false));
    let later = At::Frame(Frame::new(8 * BLOCK));
    transport.command(play(later), Frame::new(BLOCK)).unwrap();
    // Asking whether to wake reads nothing.
    let block = Samples::new(BLOCK as usize);
    assert!(node.wakes(Frame::new(2 * BLOCK), block));
    assert!(node.wakes(Frame::new(2 * BLOCK), block));
    assert_eq!(read_new(&mut node, 2 * BLOCK), (true, true));
    assert_eq!(read_new(&mut node, 3 * BLOCK), (true, false));
    // A plain read takes it too.
    transport
        .command(play(At::NextBar), Frame::new(3 * BLOCK))
        .unwrap();
    node.read(Frame::new(4 * BLOCK)..Frame::new(5 * BLOCK), |_| {});
    assert_eq!(read_new(&mut node, 5 * BLOCK), (true, false));
}

#[test]
fn a_transport_of_another_rate_is_new_once() {
    let publisher = Publisher::new(stopped());
    let (mut node, _collector) = synced(&TransportSource::from(&publisher));
    assert_eq!(read_new(&mut node, 0), (true, true));
    let other_rate = Transport::new(
        TempoMap::constant(Bpm::new(120.0).unwrap()),
        MeterMap::default(),
        SampleRate::HZ_44100,
        Samples::new(BLOCK as usize),
    );
    publisher.publish(other_rate);
    assert_eq!(read_new(&mut node, BLOCK), (false, true));
    assert_eq!(read_new(&mut node, 2 * BLOCK), (false, false));
    publisher.publish(stopped());
    assert_eq!(read_new(&mut node, 3 * BLOCK), (true, true));
}

#[test]
fn a_host_that_jumps_is_new_and_one_that_plays_on_is_not() {
    let mut host = HostTransportWriter::new(SampleRate::HZ_48000, Samples::new(BLOCK as usize));
    let (mut node, _collector) = synced(&host.source());
    assert_eq!(read_new(&mut node, 0), (true, true));
    host.update(Frame::new(BLOCK), host_at(0.0, true));
    assert_eq!(read_new(&mut node, BLOCK), (true, true));
    // A block later the host is where the song has played to.
    let beats = BLOCK as f64 / 24_000.0;
    host.update(Frame::new(2 * BLOCK), host_at(beats, true));
    assert_eq!(read_new(&mut node, 2 * BLOCK), (true, false));
    host.update(Frame::new(3 * BLOCK), host_at(64.0, true));
    assert!(node.wakes(Frame::new(3 * BLOCK), Samples::new(BLOCK as usize)));
    assert_eq!(read_new(&mut node, 3 * BLOCK), (true, true));
}

/// Play, then the call that ends commands, then the graph gets latency, all before frame 272 is
/// rendered: the Play on it still moves.
#[test]
fn a_command_on_the_next_frame_is_not_ended_and_still_moves() {
    let mut transport = TransportPublisher::new(stopped());
    let now = Frame::new(272);
    transport.command(play(At::NextBlock), now).unwrap();
    transport.advance(now);
    assert!(transport.finished().is_empty());
    change_latency(&mut transport, 600, 272);
    let start = 872 + FRAMES_UNTIL_NEW_GRAPH;
    assert!(!plays_on(&transport, start - 1));
    assert!(plays_on(&transport, start));
    transport.advance(Frame::new(start + 1));
    let frame = Frame::new(start);
    assert_eq!(
        transport.finished()[0].result,
        CommandResult::Applied { frame }
    );
}

/// A node asks how many moves it must be ready for: a seek kept from the nodes while the graph is
/// committed is still one.
#[test]
fn a_move_kept_back_during_a_commit_is_still_counted() {
    let mut transport = TransportPublisher::new(stopped());
    let source = transport.source();
    let seek = Command::Seek {
        to: Beat::new(8.0),
        at: At::NextBlock,
    };
    transport.command(seek, Frame::ZERO).unwrap();
    let commit = || {
        assert!(source.current().next_change().is_none(), "kept back");
        assert_eq!(source.locates().get(), 1);
        Ok::<(), Infallible>(())
    };
    transport
        .change_latency(Samples::new(600), || Frame::ZERO, commit)
        .unwrap();
    assert_eq!(source.locates().get(), 1);
    // The count follows what is taken back afterwards.
    let _ = transport.cancel_if(Frame::ZERO, |_, _| true);
    assert_eq!(source.locates().get(), 0);
}

/// A commit that panics leaves the nodes with the Play that was kept from them, behind the longer
/// latency: the graph may have changed before the panic.
#[test]
fn a_commit_that_panics_gives_the_waiting_commands_back() {
    let mut transport = TransportPublisher::new(stopped());
    let source = transport.source();
    let at = At::Frame(Frame::new(BLOCK));
    transport.command(play(at), Frame::ZERO).unwrap();
    let commit = || -> Result<(), Infallible> {
        assert!(source.current().next_change().is_none(), "kept back");
        panic!("in the commit");
    };
    let caught = panic::catch_unwind(AssertUnwindSafe(|| {
        transport.change_latency(Samples::new(4_800), || Frame::ZERO, commit)
    }));
    assert!(caught.is_err(), "the panic goes on");
    assert!(source.current().next_change().is_some(), "given back");
    assert_eq!(transport.latency(), Samples::new(4_800));
    assert!(!plays_on(&transport, 4_799));
    assert!(plays_on(&transport, 4_800));
}

/// The graph with the lower latency was never rendered, so the nodes that run are still ahead by
/// the longer one: the Play they computed stays on its frame.
#[test]
fn a_latency_lowered_and_raised_with_no_block_between_takes_nothing_back() {
    let mut transport = TransportPublisher::new(stopped());
    change_latency(&mut transport, 9_600, 0);
    let at = At::NextBlock;
    transport.command(play(at), Frame::ZERO).unwrap();
    transport.advance(Frame::new(4_096));
    change_latency(&mut transport, 512, 4_096);
    change_latency(&mut transport, 256, 4_096);
    change_latency(&mut transport, 4_800, 4_096);
    assert!(!plays_on(&transport, 9_599));
    assert!(plays_on(&transport, 9_600));
}

/// A value given between `prepare` and the first block is new once.
#[test]
fn a_transport_given_before_the_first_block_is_new_once() {
    let mut transport = TransportPublisher::new(stopped());
    let (mut node, _collector) = synced(&transport.source());
    transport.command(play(At::NextBlock), Frame::ZERO).unwrap();
    assert_eq!(read_new(&mut node, 0), (true, true));
    assert_eq!(read_new(&mut node, BLOCK), (true, false));
}

/// A frame counter that panics after the commit leaves nothing behind: the next `advance` gives
/// the nodes the seek back, and no move is counted that was taken back.
#[test]
fn a_frame_counter_that_panics_leaves_no_move_counted() {
    let mut transport = TransportPublisher::new(stopped());
    let source = transport.source();
    let seek = Command::Seek {
        to: Beat::new(8.0),
        at: At::Frame(Frame::new(4_800)),
    };
    transport.command(seek, Frame::ZERO).unwrap();
    let committed = Cell::new(false);
    let commit = || {
        committed.set(true);
        Ok::<(), Infallible>(())
    };
    let reachable = || {
        assert!(!committed.get(), "after the commit");
        Frame::ZERO
    };
    let caught = panic::catch_unwind(AssertUnwindSafe(|| {
        transport.change_latency(Samples::new(600), reachable, commit)
    }));
    assert!(caught.is_err());
    transport.advance(Frame::new(1));
    assert!(source.current().next_change().is_some(), "given back");
    let _ = transport.cancel_if(Frame::new(1), |_, _| true);
    assert_eq!(source.locates().get(), 0);
}

/// The graph has the new latency once `commit` has returned, whatever the frame counter does
/// next: commands given later are late enough, also when a lower latency was still to be taken.
#[test]
fn a_latency_that_was_committed_counts_when_the_frame_counter_panics() {
    let mut transport = TransportPublisher::new(stopped());
    change_latency(&mut transport, 9_600, 0);
    change_latency(&mut transport, 512, 0);
    let committed = Cell::new(false);
    let commit = || {
        committed.set(true);
        Ok::<(), Infallible>(())
    };
    let reachable = || {
        assert!(!committed.get(), "after the commit");
        Frame::ZERO
    };
    let caught = panic::catch_unwind(AssertUnwindSafe(|| {
        transport.change_latency(Samples::new(12_000), reachable, commit)
    }));
    assert!(caught.is_err());
    assert_eq!(transport.latency(), Samples::new(12_000));
    // A block is rendered: the lower latency from before is not taken any more.
    transport.advance(Frame::new(BLOCK));
    assert_eq!(transport.latency(), Samples::new(12_000));
}

/// The graph with 4800 ran and computed to frame 13312, and the one with 512 did not: the Play on
/// frame 9600 was computed and stays there.
#[test]
fn a_latency_that_ran_counts_for_more_than_a_lower_one_that_did_not() {
    let mut transport = TransportPublisher::new(stopped());
    change_latency(&mut transport, 9_600, 0);
    transport.command(play(At::NextBlock), Frame::ZERO).unwrap();
    let rendered = Cell::new(8_000);
    let commit = || {
        rendered.set(8_512);
        Ok::<(), Infallible>(())
    };
    let reachable = || Frame::new(rendered.get());
    transport
        .change_latency(Samples::new(4_800), reachable, commit)
        .unwrap();
    change_latency(&mut transport, 512, 8_512);
    change_latency(&mut transport, 9_600, 8_512);
    assert!(!plays_on(&transport, 9_599));
    assert!(plays_on(&transport, 9_600));
}

/// Each change of what a source answers is notified, once, and nothing else is: a command given,
/// applied and cancelled, and those kept back and given back over a change of latency.
#[test]
fn each_change_of_the_transport_is_notified() {
    let mut transport = TransportPublisher::new(stopped());
    let source = transport.source();
    let (notifiers, tick) = Notifiers::new();
    let (notifier, listener) = notifiers.notifier();
    source.add_change_notifier(notifier);
    let tick = tick.expect("a thread can wait here");
    let mut ear = Ear { tick, listener };
    assert!(!ear.was_notified(), "nothing yet");

    // A seek of a stopped song, which only `advance` shows to have been made.
    let seek = |to, frame| Command::Seek {
        to: Beat::new(to),
        at: At::Frame(Frame::new(frame)),
    };
    transport.command(seek(8.0, BLOCK), Frame::ZERO).unwrap();
    assert!(ear.was_notified(), "given");
    transport.advance(Frame::new(1));
    assert!(!ear.was_notified(), "nothing is due");
    let before = source.current();
    transport.advance(Frame::new(2 * BLOCK));
    assert_ne!(*source.current(), *before);
    assert!(ear.was_notified(), "applied");
    transport.advance(Frame::new(3 * BLOCK));
    assert!(!ear.was_notified(), "nothing is left to apply");

    let commit = || Ok::<(), Infallible>(());
    let reachable = || Frame::new(3 * BLOCK);
    transport
        .change_latency(Samples::new(600), reachable, commit)
        .unwrap();
    assert!(!ear.was_notified(), "a latency with nothing waiting");

    let id = transport
        .command(seek(4.0, 20_000), Frame::new(3 * BLOCK))
        .unwrap();
    assert!(ear.was_notified());
    let commit = || {
        assert!(ear.was_notified(), "kept back");
        assert!(!ear.was_notified(), "once");
        Ok::<(), Infallible>(())
    };
    transport
        .change_latency(Samples::new(1_200), reachable, commit)
        .unwrap();
    assert!(ear.was_notified(), "given back");
    assert!(!ear.was_notified(), "once");

    let _ = transport.cancel_if(Frame::new(3 * BLOCK), |other, _| other == id);
    assert!(ear.was_notified(), "cancelled");
    let _ = transport.cancel_if(Frame::new(3 * BLOCK), |_, _| true);
    transport.update(Frame::new(3 * BLOCK), |_, _| {});
    assert!(!ear.was_notified(), "nothing to cancel or update");
}

/// Gives a play with `reachable`, and checks that it takes effect on exactly the frame that
/// `earliest_command_frame` returned for it, which is returned.
#[track_caller]
fn play_takes_effect_on_the_earliest_frame(
    transport: &mut TransportPublisher,
    reachable: u64,
) -> u64 {
    let reachable = Frame::new(reachable);
    let frame = transport.earliest_command_frame(reachable);
    let play = Command::Play { at: At::NextBlock };
    let id = transport.command(play, reachable).unwrap();
    transport.advance(frame);
    assert!(transport.finished().is_empty(), "before {frame:?}");
    transport.advance(Frame::new(frame.get() + 1));
    assert_eq!(transport.finished()[0].id, id);
    assert_eq!(
        transport.finished()[0].result,
        CommandResult::Applied { frame }
    );
    frame.get()
}

#[test]
fn the_earliest_command_frame_is_that_of_a_command_given_then() {
    let new = || TransportPublisher::new(stopped());
    assert_eq!(play_takes_effect_on_the_earliest_frame(&mut new(), 0), 0);
    assert_eq!(
        play_takes_effect_on_the_earliest_frame(&mut new(), 1_000),
        1_000
    );

    // Before the first block a commit adds no blocks.
    let mut transport = new();
    change_latency(&mut transport, 600, 0);
    assert_eq!(
        play_takes_effect_on_the_earliest_frame(&mut transport, 0),
        600
    );

    // Just after a commit, the three blocks that the new graph may take are counted.
    let mut transport = new();
    change_latency(&mut transport, 600, 1_000);
    let frame = play_takes_effect_on_the_earliest_frame(&mut transport, 1_000);
    assert_eq!(frame, 1_000 + 3 * BLOCK + 600);
}

/// A transport that plays from a frame on takes no command before it, and the answer knows.
#[test]
fn the_earliest_command_frame_is_not_before_a_transport_that_plays() {
    let mut first = TransportPublisher::new(stopped());
    let play = Command::Play { at: At::NextBlock };
    first.command(play, Frame::new(5_000)).unwrap();
    first.advance(Frame::new(5_001));
    let mut transport = TransportPublisher::new(first.machine().transport().clone());

    let frame = transport.earliest_command_frame(Frame::new(1_000));
    assert_eq!(frame, Frame::new(5_000));
    let map = TempoMap::constant(Bpm::new(60.0).unwrap());
    let tempo = Command::Tempo {
        map: map.clone(),
        at: At::NextBlock,
    };
    transport.command(tempo, Frame::new(1_000)).unwrap();
    assert_eq!(transport.machine().transport().at(frame).tempo_map(), &map);
}

/// A lower latency counts for the answer as it does for a command, without one having been given
/// since its frame was rendered.
#[test]
fn the_earliest_command_frame_counts_a_latency_that_has_gone() {
    let mut transport = TransportPublisher::new(stopped());
    change_latency(&mut transport, 600, 0);
    change_latency(&mut transport, 0, 1_000);
    // The new graph is sure to compute from here on, three blocks after the commit.
    let new_graph_from = 1_000 + 3 * BLOCK;
    let before_drop = transport.earliest_command_frame(Frame::new(new_graph_from));
    assert_eq!(before_drop, Frame::new(new_graph_from + 600));
    let later = transport.earliest_command_frame(Frame::new(10_000));
    assert_eq!(later, Frame::new(10_000));
    assert_eq!(
        play_takes_effect_on_the_earliest_frame(&mut transport, 10_000),
        10_000
    );
}

/// Frames given to `advance` are behind every command, also one given with an earlier frame.
#[test]
fn the_earliest_command_frame_is_not_behind_what_has_ended() {
    let mut transport = TransportPublisher::new(stopped());
    transport.advance(Frame::new(5_000));
    let frame = play_takes_effect_on_the_earliest_frame(&mut transport, 0);
    assert_eq!(frame, 4_999);
}
