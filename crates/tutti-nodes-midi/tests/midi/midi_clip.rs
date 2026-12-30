//! `MidiClip`: the contract, and what a published transport and clip give in a graph.

use std::sync::Barrier;
use std::sync::atomic::{AtomicBool, Ordering};

use arc_lend::Publisher;
use tutti_buffers::{Float, MaxBlock};
use tutti_graph::{Graph, NodeKey, Port, Wire};
use tutti_graph_contract::{
    Gap, Instance, change_while_skipped_is_heard, events_stay_within_the_declared_rate,
    f32_agrees_with_f64, output_does_not_depend_on_the_cut, process_does_not_allocate,
};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
use tutti_nodes_contract::midi::EVENTS_ONLY;
use tutti_nodes_midi::tutti_general_midi::receiver::{InitializedMode, Modes};
use tutti_nodes_midi::tutti_midi_effects::tutti_midi1::receiver::PedalsAndModes;
use tutti_nodes_midi::tutti_midi_file::clip::Timeline;
use tutti_nodes_midi::tutti_timeline::{
    Command, LoopRegion, Machine, Playback, StopMode, Transport,
};
use tutti_nodes_midi::{
    Capacity, ClipTimeline, Count, MidiClip, MidiClipConfig, MidiClipError, SetError,
    TransportSource,
};
use tutti_nodes_tap::{EventTap, Pull, TapItem};
use tutti_tempo::TempoMap;
use tutti_ump::{Group, Ump, sysex7};
use tutti_units::{Beat, BeatDuration, Bpm, Frame, SampleRate, Samples};

use crate::support::{BLOCK, Chain, cc, off};
use crate::time::{playing, session, stopped};

/// Notes and controllers along the loop of `session`, half a beat or 12 000 frames: one note
/// goes on past its end.
fn clip() -> ClipTimeline {
    at_beats([
        (0.0, cc(7, 90)),
        (0.001, on(60)),
        (0.002, cc(1, 40)),
        (0.01, off(60)),
        (0.02, cc(64, 127)),
        (0.49, on(62)),
        (0.75, off(62)),
    ])
}

/// A clip of packets at their beats.
pub(crate) fn at_beats(packets: impl IntoIterator<Item = (f64, Ump)>) -> ClipTimeline {
    let mut timeline = Timeline::default();
    timeline.packets = packets
        .into_iter()
        .map(|(beat, packet)| (Beat::new(beat), packet))
        .collect();
    ClipTimeline::try_from(&timeline).unwrap()
}

/// A clip from the start of the song, with no end.
pub(crate) fn placed() -> MidiClipConfig {
    MidiClipConfig::new(Beat::ZERO)
}

fn node(
    transport: &Publisher<Transport>,
    content: ClipTimeline,
) -> (MidiClip, tutti_nodes_midi::MidiClipControls) {
    MidiClip::new(transport, content, placed()).unwrap()
}

/// The node of the clip of `notes` at `config`.
fn made(
    transport: impl Into<TransportSource>,
    (notes, config): (ClipTimeline, MidiClipConfig),
) -> MidiClip {
    MidiClip::new(transport, notes, config).unwrap().0
}

fn on(key: u8) -> Ump {
    crate::support::on(key, 100)
}

fn played<F: Float>() -> Instance<F> {
    Instance::new(MidiClip::new(session(), clip(), placed()).unwrap().0)
}

#[test]
fn a_midi_clip_cuts_allocates_and_keeps_its_rate() {
    let config = RenderConfig::default();
    output_does_not_depend_on_the_cut(played::<f32>, EVENTS_ONLY, config).unwrap();
    process_does_not_allocate(played::<f32>, EVENTS_ONLY, config).unwrap();
    process_does_not_allocate(played::<f64>, EVENTS_ONLY, config).unwrap();
    events_stay_within_the_declared_rate(played::<f64>, EVENTS_ONLY, config).unwrap();
    f32_agrees_with_f64(played::<f32>, played::<f64>, EVENTS_ONLY, config, None, 0.0).unwrap();
}

#[test]
fn a_midi_clip_sleeps_while_stopped_and_a_published_play_wakes_it() {
    change_while_skipped_is_heard(
        || {
            let session = Publisher::new(stopped());
            let (node, _) = node(&session, clip());
            (Instance::<f64>::new(node), move || {
                session.publish(playing())
            })
        },
        EVENTS_ONLY,
        RenderConfig::default(),
        Gap::new(200),
        0.0,
    )
    .unwrap();
}

#[test]
fn a_published_clip_is_swapped_in_a_graph_and_a_stop_ends_its_notes() {
    let session = Publisher::new(playing());
    let first = at_beats([(0.0, on(60))]);
    let (node, controls) = node(&session, first);
    let mut chain = Chain::new(vec![Box::new(node)], 16);
    assert_eq!(chain.render(4), [(0, on(60))]);
    // Frame 2 048: the note of the first clip ends, and the second one plays from here.
    let second = at_beats([(0.125, on(64))]);
    controls.set_notes(second, placed()).unwrap();
    let heard = chain.render(6);
    let ends: Vec<u64> = heard
        .iter()
        .filter(|e| e.1.decode().unwrap().ended_note().is_some())
        .map(|e| e.0)
        .collect();
    assert_eq!(ends, [2_048]);
    assert_eq!(heard.last(), Some(&(3_000, on(64))));
    // The stop is read at frame 5 120.
    session.publish(stopped());
    let heard = chain.render(4);
    assert_eq!(heard.len(), 1);
    assert_eq!(heard[0].0, 5_120);
    assert!(heard[0].1.decode().unwrap().ended_note().is_some());
    assert_eq!(controls.losses().notes.total(), 0);
}

#[test]
fn a_midi_clip_counts_what_is_past_its_rate_and_sends_the_note_offs_later() {
    let events = (0..8u8)
        .map(|key| (0.0, on(60 + key)))
        .chain((0..8u8).map(|key| (0.0, off(60 + key))));
    let session = session();
    let (node, controls) = node(&session, at_beats(events));
    let mut chain = Chain::new(vec![Box::new(node.with_events(8))], 16);
    let heard = chain.render(2);
    assert_eq!(heard.len(), 16);
    assert!(heard[8..].iter().all(|e| e.0 == 512), "{heard:?}");
    assert_eq!(controls.losses().notes.total(), 8);
}

#[test]
fn a_midi_clip_reads_the_transport_at_its_output_frame() {
    let clip = at_beats([(0.125, on(60))]);
    let (mut node, _) = MidiClip::new(session(), clip, placed()).unwrap();
    let mut rig = NodeRig::<f32>::prepare(&mut node, RenderConfig::default()).unwrap();
    let [output] = rig.declaration().event_outputs().indices().unwrap();
    // The block starts at frame 2 000, and what the node writes comes out 900 frames on.
    let comes_out = OutputFrame::new(
        Frame::new(2_000),
        Alignment::new(Samples::new(900)),
        Arrival::new(Samples::ZERO),
    );
    rig.run(Samples::new(512), comes_out).unwrap();
    // Beat 0.125 is frame 3 000, 100 into the block.
    let out: Vec<_> = rig
        .event_output(output)
        .events(Samples::new(512))
        .iter()
        .map(|e| (e.offset.get(), *e.value))
        .collect();
    assert_eq!(out, [(100, on(60))]);
}

#[test]
fn a_midi_clip_reads_its_chase_with_the_room_it_was_made_with() {
    // A Real Time Single Note Tuning Change of program 3 of bank 1, then a note at beat 8.
    let change = sysex7::Packets::from_payload(
        Group::MIN,
        sysex7::Payload::try_from([0x7F, 0x7F, 0x08, 0x07, 1, 3, 1, 60, 61, 0, 0].as_slice())
            .unwrap(),
    );
    let events: Vec<(f64, Ump)> = change.map(|p| (0.0, p)).chain([(8.0, on(60))]).collect();
    // Playback starts at beat 0.25, past the change: only a chase sends it.
    let sent = |node: MidiClip| Chain::new(vec![Box::new(node)], 16).render(2).len();
    let part_way = Playback::Playing {
        since: Frame::ZERO,
        from: Beat::new(0.25),
    };
    let session = Publisher::new(stopped().with_playback(part_way).unwrap());
    let node = |events: &[(f64, Ump)]| node(&session, at_beats(events.to_vec())).0;
    assert_eq!(sent(node(&events)), 0);
    let count = |count| Count::new(count).unwrap();
    let room = Capacity::new(count(2), count(128));
    assert!(sent(node(&events).with_tuning(room)) > 0);
}

#[test]
fn a_midi_clip_reads_its_content_in_the_modes_it_is_given() {
    // Volume, then General MIDI 2 System On, which resets a device that is that and nothing
    // else and means nothing to one of its own mode.
    let system_on = sysex7::Packets::from_payload(
        Group::MIN,
        sysex7::Payload::try_from([0x7E, 0x7F, 0x09, 0x03].as_slice()).unwrap(),
    );
    let events: Vec<(f64, Ump)> = [(0.0, cc(7, 40))]
        .into_iter()
        .chain(system_on.map(|p| (0.1, p)))
        .chain([(8.0, on(60))])
        .collect();
    let part_way = Playback::Playing {
        since: Frame::ZERO,
        from: Beat::new(0.25),
    };
    let session = Publisher::new(stopped().with_playback(part_way).unwrap());
    let sent = |node: MidiClip| Chain::new(vec![Box::new(node)], 16).render(2);
    let volume = |heard: &[(u64, Ump)]| heard.iter().any(|e| e.1 == cc(7, 40));

    let (plain, _) = node(&session, at_beats(events.clone()));
    assert!(!volume(&sent(plain)));

    let own = Modes::Own(InitializedMode::PLAIN, PedalsAndModes::Keep);
    let (clip, controls) = node(&session, at_beats(events));
    let clip = clip.with_modes(own);
    // The content it was made with is worked out again, so a jump in it reads no further back,
    // and so is that of a fork.
    assert!(volume(&sent(clip)));
    let (forked, _) = controls.fork(&session).unwrap();
    assert!(volume(&sent(forked)));
}

/// 120 BPM at 48 kHz, 24 000 frames a beat, playing from beat 0 on frame 0, with no loop.
fn straight() -> Transport {
    let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    Transport::new(
        tempo,
        Default::default(),
        SampleRate::HZ_48000,
        Samples::new(BLOCK),
    )
    .with_playback(Playback::Playing {
        since: Frame::ZERO,
        from: Beat::ZERO,
    })
    .unwrap()
}

/// What comes out of `clips`, both wired into one port, in `blocks` blocks, calling `before`
/// ahead of each with its first frame. The graph merges the events of a frame in the order of the
/// keys of the nodes, which `keys` gives.
fn merged(
    clips: [MidiClip; 2],
    keys: [u64; 2],
    blocks: u64,
    mut before: impl FnMut(u64),
) -> Vec<(u64, Ump)> {
    let parts = Graph::<f32>::builder()
        .max_block(MaxBlock::new(Samples::new(BLOCK)).unwrap())
        .workers(0)
        .build()
        .unwrap();
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);
    let (tap, mut reader) = EventTap::<f32>::new(64);
    let into = NodeKey::new(3);
    let ports = graph.add(into, Box::new(tap)).unwrap();
    let [input] = ports.event_inputs().indices().unwrap();
    for (clip, key) in clips.into_iter().zip(keys) {
        let key = NodeKey::new(key);
        let ports = graph.add(key, Box::new(clip)).unwrap();
        let [output] = ports.event_outputs().indices().unwrap();
        graph
            .connect(Wire::event(Port::new(key, output), Port::new(into, input)))
            .unwrap();
    }
    graph.commit().unwrap();
    for block in 0..blocks {
        before(block * BLOCK as u64);
        renderer.render(Samples::new(BLOCK), |_, _, _| {});
    }
    let mut heard = Vec::new();
    while let Pull::Ready(item) = reader.pull() {
        if let TapItem::Event(event) = item {
            heard.push((event.frame.get(), event.event));
        }
    }
    heard
}

/// The key orders of two nodes: the one added first, then the other.
const ORDERS: [[u64; 2]; 2] = [[1, 2], [2, 1]];

#[test]
fn a_clip_that_ends_where_another_starts_leaves_its_note_of_the_same_key() {
    for keys in ORDERS {
        let session = Publisher::new(straight());
        let first = (
            at_beats([(0.0, on(60)), (2.0, off(60))]),
            placed().with_length(BeatDuration::new(1.0)),
        );
        let second = (
            at_beats([(0.0, on(60))]),
            MidiClipConfig::new(Beat::new(1.0)),
        );
        let clips = [first, second].map(|clip| made(&session, clip));
        let heard = merged(clips, keys, 48, |_| {});
        assert_eq!(
            heard,
            [(0, on(60)), (23_999, off(60)), (24_000, on(60))],
            "{keys:?}"
        );
    }
}

#[test]
fn a_seek_from_one_clip_into_another_leaves_the_note_of_the_one_it_comes_into() {
    for keys in ORDERS {
        let session = Publisher::new(straight());
        let first = (
            at_beats([(0.0, on(60)), (4.0, off(60))]),
            placed().with_length(BeatDuration::new(4.0)),
        );
        // Its note is on beat 5 of the song, where the seek goes.
        let second = (
            at_beats([(1.0, on(60))]),
            MidiClipConfig::new(Beat::new(4.0)),
        );
        let clips = [first, second].map(|clip| made(&session, clip));
        let seek = 47 * BLOCK as u64;
        let heard = merged(clips, keys, 48, |start| {
            if start == seek {
                let mut machine = Machine::new(straight());
                let command = Command::Seek {
                    to: Beat::new(5.0),
                    at: Frame::new(seek).into(),
                };
                machine.command(command, Frame::ZERO).unwrap();
                session.publish(machine.advance(Frame::new(seek)).unwrap().clone());
            }
        });
        assert_eq!(
            heard,
            [(0, on(60)), (seek, off(60)), (seek + 1, on(60))],
            "{keys:?}"
        );
    }
}

#[test]
fn a_refused_config_is_given_back_and_changes_nothing() {
    let session = session();
    let (_clip, controls) = node(&session, clip());
    let before = controls.config();
    let refused = before.with_length(BeatDuration::new(-1.0));
    let length = BeatDuration::new(-1.0);
    let error = MidiClipError::Length { length };
    assert_eq!(controls.check(&refused), Err(error));
    assert_eq!(
        controls.set(refused),
        Err(SetError::RefusedByCheck {
            value: refused,
            reason: error,
        })
    );
    assert_eq!(controls.config(), before);
    let other = at_beats([(0.0, on(72))]);
    assert_eq!(
        controls.set_notes(other.clone(), refused),
        Err(SetError::RefusedByCheck {
            value: (other, refused),
            reason: error,
        })
    );
    assert_eq!((controls.notes(), controls.config()), (clip(), before));
    assert!(MidiClip::new(&session, clip(), refused).is_err());
}

#[test]
fn a_config_that_only_moves_the_edges_leaves_the_note_and_a_move_ends_it() {
    let session = Publisher::new(straight());
    let notes = at_beats([(0.0, on(60)), (3.0, off(60))]);
    let config = MidiClipConfig::new(Beat::new(0.1));
    let (clip, controls) = MidiClip::new(&session, notes, config).unwrap();
    let mut chain = Chain::new(vec![Box::new(clip)], 16);
    assert_eq!(chain.render(32), [(2_400, on(60))]);
    // The right edge, then the left one, trimmed behind the position by figures whose sums do
    // not give the start back to the last bit.
    let longer = controls.config().with_length(BeatDuration::new(8.0));
    controls.set(longer).unwrap();
    assert_eq!(chain.render(4), []);
    let mut trimmed = longer.with_content_start(Beat::new(0.2));
    trimmed.start = Beat::new(0.1 + 0.2);
    controls.set(trimmed).unwrap();
    assert_eq!(chain.render(4), []);
    trimmed.start = Beat::new(0.31);
    controls.set(trimmed).unwrap();
    assert_eq!(chain.render(4), [(40 * 512, off(60))]);
}

#[test]
fn a_loop_set_on_a_playing_clip_repeats_its_notes_and_cuts_none() {
    let session = Publisher::new(straight());
    let notes = at_beats([(0.0, on(60)), (0.1, off(60)), (0.15, on(62))]);
    let (clip, controls) = MidiClip::new(&session, notes, MidiClipConfig::new(Beat::ZERO)).unwrap();
    let mut chain = Chain::new(vec![Box::new(clip)], 16);
    assert_eq!(chain.render(2), [(0, on(60))]);
    let region = LoopRegion::new(Beat::ZERO, Beat::new(0.25)).unwrap();
    controls
        .set(controls.config().with_content_loop(region))
        .unwrap();
    // A quarter of a beat is 6 000 frames.
    assert_eq!(
        chain.render(16),
        [
            (2_400, off(60)),
            (3_600, on(62)),
            (6_000, off(62)),
            (6_000, on(60)),
            (8_400, off(60)),
        ]
    );
}

#[test]
fn a_fork_plays_the_clip_at_its_place_under_its_own_transport() {
    let session = session();
    let notes = at_beats([(0.0, on(60)), (0.5, off(60))]);
    let config = MidiClipConfig::new(Beat::new(1.0));
    let (_clip, controls) = MidiClip::new(&session, notes, config).unwrap();
    let other = Publisher::new(straight());
    let (fork, others) = controls.fork(&other).unwrap();
    assert_eq!(others.config(), controls.config());
    assert_eq!(others.notes(), controls.notes());
    let mut chain = Chain::new(vec![Box::new(fork)], 16);
    assert_eq!(chain.render(71), [(24_000, on(60)), (36_000, off(60))]);
}

#[test]
fn a_change_of_the_length_from_elsewhere_keeps_the_place_set_through_the_controls() {
    let session = Publisher::new(straight());
    let described = (at_beats([(0.0, on(60)), (2.0, off(60))]), placed());
    let (clip, controls) = node(&session, described.0.clone());
    let mut moved = controls.config();
    moved.start = Beat::new(1.0);
    controls.set(moved).unwrap();
    let with_length = |beats| {
        let config = described.1.with_length(BeatDuration::new(beats));
        (described.0.clone(), config)
    };
    let shorter = with_length(1.0);
    controls.set_changes(&described, &shorter).unwrap();
    let config = controls.config();
    assert_eq!(
        (config.start, config.length),
        (Beat::new(1.0), Some(BeatDuration::new(1.0)))
    );
    let mut chain = Chain::new(vec![Box::new(clip)], 16);
    assert_eq!(chain.render(96), [(24_000, on(60)), (47_999, off(60))]);

    // A change that cannot be played gives back the config in force with it applied.
    let none = with_length(0.0);
    let length = BeatDuration::new(0.0);
    assert_eq!(
        controls.set_changes(&described, &none),
        Err(SetError::RefusedByCheck {
            value: (described.0.clone(), config.with_length(length)),
            reason: MidiClipError::Length { length },
        })
    );
    assert_eq!(controls.config(), config);
}

/// The pair is from one reading: while another thread gives the clip one set of notes with its
/// config and then another, no pair mixes them.
#[test]
fn notes_and_config_never_mix_two_sets() {
    let session = Publisher::new(straight());
    let first = (at_beats([(0.0, on(60))]), placed());
    let second = (
        at_beats([(0.0, on(64))]),
        MidiClipConfig::new(Beat::new(8.0)),
    );
    let (_clip, controls) = node(&session, first.0.clone());
    let is_done = AtomicBool::new(false);
    let start_together = Barrier::new(2);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            start_together.wait();
            for _ in 0..20_000 {
                for (notes, config) in [&second, &first] {
                    controls.set_notes(notes.clone(), *config).unwrap();
                }
            }
            is_done.store(true, Ordering::SeqCst);
        });
        start_together.wait();
        while !is_done.load(Ordering::SeqCst) {
            let read = controls.notes_and_config();
            assert!(read == first || read == second, "{read:?}");
        }
    });
}

#[test]
fn a_config_set_alone_keeps_the_notes_set_before_it() {
    let session = Publisher::new(straight());
    let (clip, controls) = node(&session, at_beats([(0.0, on(60))]));
    let other = at_beats([(0.0, on(64))]);
    controls.set_notes(other.clone(), placed()).unwrap();
    let later = MidiClipConfig::new(Beat::new(1.0));
    controls.set(later).unwrap();
    assert_eq!(
        (controls.notes(), controls.config()),
        (other.clone(), later)
    );
    // A change whose two sides have the same notes leaves those in force, whatever they are.
    let described = (at_beats([(0.0, on(72))]), placed());
    let longer = (
        described.0.clone(),
        placed().with_length(BeatDuration::new(2.0)),
    );
    controls.set_changes(&described, &longer).unwrap();
    assert_eq!(controls.notes(), other);
    let mut chain = Chain::new(vec![Box::new(clip)], 16);
    assert_eq!(chain.render(48), [(24_000, on(64))]);
}

#[test]
fn a_change_is_checked_as_it_would_be_set_and_the_check_changes_nothing() {
    let session = Publisher::new(straight());
    let before = (at_beats([(0.0, on(60))]), placed());
    let (clip, controls) = node(&session, before.0.clone());
    let moved = MidiClipConfig::new(Beat::new(2.0));
    controls.set(moved).unwrap();

    let none = (
        at_beats([(0.0, on(64))]),
        placed().with_length(BeatDuration::new(0.0)),
    );
    let refused = controls.check_changes(&before, &none);
    assert_eq!(
        refused,
        Err(SetError::RefusedByCheck {
            value: (none.0.clone(), moved.with_length(BeatDuration::new(0.0))),
            reason: MidiClipError::Length {
                length: BeatDuration::new(0.0)
            },
        })
    );
    assert_eq!(controls.set_changes(&before, &none).map(drop), refused);
    assert_eq!(
        (controls.notes(), controls.config()),
        (before.0.clone(), moved)
    );

    let other = (at_beats([(0.0, on(64))]), placed());
    assert_eq!(controls.check_changes(&before, &other), Ok(()));
    assert_eq!(
        (controls.notes(), controls.config()),
        (before.0.clone(), moved)
    );
    let mut chain = Chain::new(vec![Box::new(clip)], 16);
    // Beat 2 is frame 48 000: the checks left the clip where and as it was.
    assert_eq!(chain.render(96), [(48_000, on(60))]);

    assert!(controls.set_changes(&before, &other).is_ok());
    assert_eq!((controls.notes(), controls.config()), (other.0, moved));
}

/// [`straight`] before it plays.
fn halted() -> Transport {
    let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    Transport::new(
        tempo,
        Default::default(),
        SampleRate::HZ_48000,
        Samples::new(BLOCK),
    )
}

/// Gives `machine` the `commands` of frame `at`, and publishes what is then in force.
fn command(
    machine: &mut Machine,
    session: &Publisher<Transport>,
    at: u64,
    commands: impl IntoIterator<Item = Command>,
) {
    for command in commands {
        machine.command(command, Frame::new(at)).unwrap();
    }
    session.publish(machine.advance(Frame::new(at)).unwrap().clone());
}

fn stop(at: u64) -> Command {
    Command::Stop {
        mode: StopMode::Pause,
        at: Frame::new(at).into(),
    }
}

fn seek(at: u64, to: f64) -> Command {
    Command::Seek {
        to: Beat::new(to),
        at: Frame::new(at).into(),
    }
}

fn play(at: u64) -> Command {
    Command::Play {
        at: Frame::new(at).into(),
    }
}

/// A clip on the first beat of the song and one after it, both with a note of the same key.
fn two_clips(session: &Publisher<Transport>) -> [MidiClip; 2] {
    let first = (
        at_beats([(0.0, on(60))]),
        placed().with_length(BeatDuration::new(1.0)),
    );
    let second = (
        at_beats([(0.0, on(60))]),
        MidiClipConfig::new(Beat::new(1.0)),
    );
    [first, second].map(|clip| made(session, clip))
}

#[test]
fn a_play_after_a_stop_strikes_the_first_note_of_a_clip_on_its_frame() {
    let (stopped_at, played_at) = (47 * BLOCK as u64, 48 * BLOCK as u64);
    for keys in ORDERS {
        let session = Publisher::new(straight());
        let mut machine = Machine::new(straight());
        let heard = merged(two_clips(&session), keys, 49, |start| {
            if start == stopped_at {
                let commands = [stop(start), seek(start, 0.0)];
                command(&mut machine, &session, start, commands);
            } else if start == played_at {
                command(&mut machine, &session, start, [play(start)]);
            }
        });
        assert_eq!(
            heard,
            [
                (0, on(60)),
                (23_999, off(60)),
                (24_000, on(60)),
                (stopped_at, off(60)),
                (played_at, on(60)),
            ],
            "{keys:?}"
        );
    }
}

#[test]
fn a_stop_and_a_play_on_one_frame_leave_the_note_of_the_clip_they_come_into() {
    let at = 4 * BLOCK as u64;
    for keys in ORDERS {
        let session = Publisher::new(straight());
        let mut machine = Machine::new(straight());
        let first = (
            at_beats([(0.0, on(60))]),
            placed().with_length(BeatDuration::new(4.0)),
        );
        let second = (
            at_beats([(1.0, on(60))]),
            MidiClipConfig::new(Beat::new(4.0)),
        );
        let clips = [first, second].map(|clip| made(&session, clip));
        let heard = merged(clips, keys, 5, |start| {
            if start == at {
                let commands = [stop(at), seek(at, 5.0), play(at)];
                command(&mut machine, &session, start, commands);
            }
        });
        assert_eq!(
            heard,
            [(0, on(60)), (at, off(60)), (at + 1, on(60))],
            "{keys:?}"
        );
    }
}

#[test]
fn a_play_queued_for_a_frame_inside_a_block_strikes_a_note_there() {
    // In the second block, and in a later one that the node may sleep up to.
    for on_frame in [700, 5_000] {
        let session = Publisher::new(halted());
        let mut machine = Machine::new(halted());
        let (clip, _) = node(&session, at_beats([(0.0, on(60))]));
        let mut chain = Chain::new(vec![Box::new(clip)], 16);
        assert_eq!(chain.render(1), []);
        machine.command(play(on_frame), Frame::new(512)).unwrap();
        session.publish(machine.transport().clone());
        assert_eq!(chain.render(12), [(on_frame, on(60))]);
    }
}

#[test]
fn an_export_from_the_middle_of_a_clip_is_as_the_same_bar_played_through() {
    let content = || {
        at_beats([
            (1.0, on(50)),
            (2.0, off(50)),
            (4.0, cc(7, 90)),
            (4.0, on(60)),
            (5.0, off(60)),
            (7.5, on(62)),
            (7.75, off(62)),
        ])
    };
    let render = |transport: Transport, blocks| {
        let session = Publisher::new(transport);
        let (clip, _) = node(&session, content());
        Chain::new(vec![Box::new(clip)], 16).render(blocks)
    };
    // Beats 4 to 8 are frames 96 000 to 192 000 of the song.
    let through = render(straight(), 375);
    let bar: Vec<_> = through
        .into_iter()
        .filter_map(|(frame, packet)| frame.checked_sub(96_000).map(|frame| (frame, packet)))
        .collect();
    let from_beat_4 = halted()
        .with_playback(Playback::Playing {
            since: Frame::ZERO,
            from: Beat::new(4.0),
        })
        .unwrap();
    let export = render(from_beat_4, 187);
    assert_eq!(
        export,
        [
            (0, cc(7, 90)),
            (0, on(60)),
            (24_000, off(60)),
            (84_000, on(62)),
            (90_000, off(62)),
        ]
    );
    assert_eq!(export, bar);
}
