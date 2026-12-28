//! `ClipPlayer`: the contract, and what a published transport and clip give in a graph.

use arc_lend::Publisher;
use tutti_buffers::Float;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
use tutti_nodes_contract::midi::EVENTS_ONLY;
use tutti_nodes_contract::{
    Instance, SkipWrite, events_stay_within_the_declared_rate, f32_agrees_with_f64,
    output_does_not_depend_on_the_cut, process_does_not_allocate, write_while_skipped_is_heard,
};
use tutti_nodes_midi::tutti_general_midi::receiver::{InitializedMode, Modes};
use tutti_nodes_midi::tutti_midi_effects::tutti_midi1::receiver::PedalsAndModes;
use tutti_nodes_midi::tutti_midi_file::clip::Timeline;
use tutti_nodes_midi::tutti_timeline::Playback;
use tutti_nodes_midi::{Capacity, ClipPlayer, ClipTimeline, Count};
use tutti_ump::{Group, Ump, sysex7};
use tutti_units::{Beat, Frame, Samples};

use crate::support::{Chain, cc, off};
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

fn on(key: u8) -> Ump {
    crate::support::on(key, 100)
}

fn played<F: Float>() -> Instance<F> {
    Instance::new(ClipPlayer::new(session(), clip()).0)
}

#[test]
fn a_clip_player_cuts_allocates_and_keeps_its_rate() {
    let config = RenderConfig::default();
    output_does_not_depend_on_the_cut(played::<f32>, EVENTS_ONLY, config);
    process_does_not_allocate(played::<f32>, EVENTS_ONLY, config);
    process_does_not_allocate(played::<f64>, EVENTS_ONLY, config);
    events_stay_within_the_declared_rate(played::<f64>, EVENTS_ONLY, config);
    f32_agrees_with_f64(played::<f32>, played::<f64>, EVENTS_ONLY, config, 0.0);
}

#[test]
fn a_clip_player_sleeps_while_stopped_and_a_published_play_wakes_it() {
    write_while_skipped_is_heard(
        || {
            let session = Publisher::new(stopped());
            let (node, _) = ClipPlayer::new(&session, clip());
            (Instance::<f64>::new(node), move || {
                session.publish(playing())
            })
        },
        EVENTS_ONLY,
        RenderConfig::default(),
        SkipWrite::new(200),
        0.0,
    );
}

#[test]
fn a_published_clip_is_swapped_in_a_graph_and_a_stop_ends_its_notes() {
    let session = Publisher::new(playing());
    let first = at_beats([(0.0, on(60))]);
    let (node, controls) = ClipPlayer::new(&session, first);
    let mut chain = Chain::new(vec![Box::new(node)], 16);
    assert_eq!(chain.render(4), [(1, on(60))]);
    // Frame 2 048: the note of the first clip ends, and the second one plays from here.
    let second = at_beats([(0.125, on(64))]);
    controls.clip.set(second);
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
    assert_eq!(controls.readings.notes.losses.get().total(), 0);
}

#[test]
fn a_clip_player_counts_what_is_past_its_rate_and_sends_the_note_offs_later() {
    let events = (0..8u8)
        .map(|key| (0.0, on(60 + key)))
        .chain((0..8u8).map(|key| (0.0, off(60 + key))));
    let session = session();
    let (node, controls) = ClipPlayer::new(&session, at_beats(events));
    let mut chain = Chain::new(vec![Box::new(node.with_events(8))], 16);
    // The play is not known before frame 0, so the notes start on frame 1. The port takes 8
    // events in any 512 frames, so the Note Offs go with the call that starts past frame 512.
    let heard = chain.render(3);
    assert_eq!(heard.len(), 16);
    assert!(heard[..8].iter().all(|e| e.0 == 1), "{heard:?}");
    assert!(heard[8..].iter().all(|e| e.0 == 1_024), "{heard:?}");
    assert_eq!(controls.readings.notes.losses.get().total(), 8);
}

#[test]
fn a_clip_player_reads_the_transport_at_its_output_frame() {
    let clip = at_beats([(0.125, on(60))]);
    let (mut node, _) = ClipPlayer::new(session(), clip);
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
fn a_clip_player_reads_its_chase_with_the_room_it_was_made_with() {
    // A Real Time Single Note Tuning Change of program 3 of bank 1, then a note at beat 8.
    let change = sysex7::Packets::from_payload(
        Group::MIN,
        sysex7::Payload::try_from([0x7F, 0x7F, 0x08, 0x07, 1, 3, 1, 60, 61, 0, 0].as_slice())
            .unwrap(),
    );
    let events: Vec<(f64, Ump)> = change.map(|p| (0.0, p)).chain([(8.0, on(60))]).collect();
    // Playback starts at beat 0.25, past the change: only a chase sends it.
    let sent = |node: ClipPlayer| Chain::new(vec![Box::new(node)], 16).render(2).len();
    let part_way = Playback::Playing {
        since: Frame::ZERO,
        from: Beat::new(0.25),
    };
    let session = Publisher::new(stopped().with_playback(part_way).unwrap());
    let node = |events: &[(f64, Ump)]| ClipPlayer::new(&session, at_beats(events.to_vec())).0;
    assert_eq!(sent(node(&events)), 0);
    let count = |count| Count::new(count).unwrap();
    let room = Capacity::new(count(2), count(128));
    assert!(sent(node(&events).with_tuning(room)) > 0);
}

#[test]
fn a_clip_player_reads_its_clip_in_the_modes_it_is_given() {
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
    let sent = |node: ClipPlayer| Chain::new(vec![Box::new(node)], 16).render(2);
    let volume = |heard: &[(u64, Ump)]| heard.iter().any(|e| e.1 == cc(7, 40));

    let (node, _) = ClipPlayer::new(&session, at_beats(events.clone()));
    assert!(!volume(&sent(node)));

    let own = Modes::Own(InitializedMode::PLAIN, PedalsAndModes::Keep);
    let (node, controls) = ClipPlayer::new(&session, at_beats(events));
    let node = node.with_modes(own);
    // The clip it was made with is worked out again, so a jump in it reads no further back.
    assert_eq!(controls.clip.get().modes(), own);
    assert!(volume(&sent(node)));
}
