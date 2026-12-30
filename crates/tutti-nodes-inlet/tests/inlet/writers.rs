//! The event inlet with several writers: the queues merged by frame, what ends one writer's notes
//! and pedals, and what each writer counts.

use crate::support::{config, damper, note_off, note_on, play, refusal};
use std::cell::RefCell;
use std::num::NonZeroUsize;
use std::sync::mpsc::TrySendError;
use tutti_graph_contract::{Release, removal_ends_what_it_started};
use tutti_graph_node::testing::{NodeRig, prepare_alone};
use tutti_graph_node::{Alignment, Arrival, OutputFrame};
use tutti_nodes_contract::allocates_nothing;
use tutti_nodes_inlet::{EventInlet, EventInletWriter, InletError};
use tutti_units::{Frame, Losses, Samples};

fn writers(count: usize, capacity: usize) -> (EventInlet, Vec<EventInletWriter>) {
    EventInlet::with_writers(NonZeroUsize::new(count).unwrap(), capacity)
}

fn push(writer: &mut EventInletWriter, events: &[(u64, tutti_ump::Ump)]) {
    for &(frame, event) in events {
        writer.push(Frame::new(frame), event).unwrap();
    }
}

#[test]
fn the_queues_are_merged_by_frame_and_at_one_frame_by_the_writers_index() {
    let (mut inlet, mut w) = writers(3, 8);
    let mut rig = NodeRig::<f32>::prepare(&mut inlet, config(64)).unwrap();
    push(&mut w[2], &[(5, note_on(5)), (40, note_on(6))]);
    push(&mut w[1], &[(10, note_on(3)), (40, note_on(4))]);
    push(
        &mut w[0],
        &[(20, note_on(1)), (40, note_on(2)), (40, note_on(7))],
    );
    assert_eq!(
        play(&mut rig, 0, 64),
        [
            (5, note_on(5)),
            (10, note_on(3)),
            (20, note_on(1)),
            (40, note_on(2)),
            (40, note_on(7)),
            (40, note_on(4)),
            (40, note_on(6)),
        ]
    );
    for writer in &w {
        assert_eq!(writer.losses(), Losses::ZERO);
    }
}

#[test]
fn events_that_are_past_go_by_the_writers_index_not_by_their_frames() {
    let (mut inlet, mut w) = writers(2, 8);
    let mut rig = NodeRig::<f32>::prepare(&mut inlet, config(64)).unwrap();
    push(&mut w[0], &[(50, note_on(1))]);
    push(&mut w[1], &[(10, note_on(2))]);
    assert_eq!(play(&mut rig, 100, 64), [(0, note_on(1)), (0, note_on(2))]);
}

#[test]
fn a_writers_late_event_makes_no_event_of_another_late() {
    let (mut inlet, mut w) = writers(2, 8);
    let mut rig = NodeRig::<f32>::prepare(&mut inlet, config(64)).unwrap();
    push(&mut w[0], &[(30, note_on(1)), (20, note_on(2))]);
    push(&mut w[1], &[(25, note_on(3)), (30, note_on(4))]);
    assert_eq!(
        play(&mut rig, 0, 64),
        [
            (25, note_on(3)),
            (30, note_on(1)),
            (30, note_on(2)),
            (30, note_on(4))
        ]
    );
    assert_eq!(w[0].losses(), Losses::late(1));
    assert_eq!(w[1].losses(), Losses::ZERO);
}

#[test]
fn ending_one_writers_notes_ends_its_notes_and_pedals_and_no_others() {
    let (mut inlet, mut w) = writers(2, 8);
    let mut rig = NodeRig::<f32>::prepare(&mut inlet, config(64)).unwrap();
    push(&mut w[0], &[(0, note_on(60)), (1, damper(127))]);
    push(&mut w[1], &[(2, note_on(64))]);
    w[0].end_notes(Frame::new(70));
    assert_eq!(play(&mut rig, 0, 64).len(), 3);
    assert_eq!(play(&mut rig, 64, 64), [(6, note_off(60)), (6, damper(0))]);
    w[1].end_notes(Frame::new(128));
    assert_eq!(play(&mut rig, 128, 64), [(0, note_off(64))]);
}

#[test]
fn a_dropped_writer_ends_its_notes_once_its_queue_is_played() {
    let (mut inlet, mut w) = writers(2, 8);
    let mut rig = NodeRig::<f32>::prepare(&mut inlet, config(64)).unwrap();
    push(&mut w[1], &[(0, note_on(64))]);
    let mut first = w.remove(0);
    push(&mut first, &[(3, note_on(60)), (100, note_on(62))]);
    drop(first);
    assert_eq!(play(&mut rig, 0, 64), [(0, note_on(64)), (3, note_on(60))]);
    assert_eq!(
        play(&mut rig, 64, 64),
        [(36, note_on(62)), (36, note_off(60)), (36, note_off(62))]
    );
    assert_eq!(play(&mut rig, 128, 64), []);
}

#[test]
fn a_full_queue_still_takes_the_end_of_its_notes() {
    let (mut inlet, mut writer) = EventInlet::new(2);
    let mut rig = NodeRig::<f32>::prepare(&mut inlet, config(64)).unwrap();
    push(&mut writer, &[(1, note_on(60)), (2, note_on(64))]);
    writer.end_notes(Frame::new(3));
    assert_eq!(writer.remaining_capacity(), 0);
    assert!(matches!(
        writer.push(Frame::new(4), note_on(67)),
        Err(TrySendError::Full(_))
    ));
    assert_eq!(
        play(&mut rig, 0, 64),
        [
            (1, note_on(60)),
            (2, note_on(64)),
            (3, note_off(60)),
            (3, note_off(64))
        ]
    );
    assert_eq!(writer.remaining_capacity(), 2);
}

#[test]
fn the_end_takes_room_in_the_queue_once_and_only_after_an_event() {
    let (_inlet, mut writer) = EventInlet::new(4);
    writer.end_notes(Frame::new(0));
    assert_eq!(writer.remaining_capacity(), 4);
    push(&mut writer, &[(1, note_on(60))]);
    writer.end_notes(Frame::new(2));
    writer.end_notes(Frame::new(3));
    assert_eq!(writer.remaining_capacity(), 2);
}

#[test]
fn a_writer_is_used_again_with_no_notes_and_its_losses_go_on() {
    let (mut inlet, mut writer) = EventInlet::new(8);
    let mut rig = NodeRig::<f32>::prepare(&mut inlet, config(64)).unwrap();
    push(&mut writer, &[(10, note_on(60))]);
    // The first source is a late one.
    assert_eq!(play(&mut rig, 64, 64), [(0, note_on(60))]);
    assert_eq!(writer.losses(), Losses::late(1));
    writer.end_notes(Frame::new(128));
    // The second writes before the end is played: it plays after it.
    let began = writer.losses();
    push(&mut writer, &[(130, note_on(64)), (129, note_on(65))]);
    assert_eq!(
        play(&mut rig, 128, 64),
        [(0, note_off(60)), (2, note_on(64)), (2, note_on(65))]
    );
    assert_eq!(writer.losses(), Losses::late(2));
    assert_eq!(writer.losses().late - began.late, 1);
    writer.end_notes(Frame::new(192));
    assert_eq!(
        play(&mut rig, 192, 64),
        [(0, note_off(64)), (0, note_off(65))]
    );
}

#[test]
fn each_writer_counts_its_own_losses_and_keeps_its_own_notes() {
    let (inlet, mut w) = writers(2, 8);
    let mut inlet = inlet.with_note_capacity(1);
    let mut rig = NodeRig::<f32>::prepare(&mut inlet, config(64)).unwrap();
    push(&mut w[0], &[(100, note_on(60))]);
    push(&mut w[1], &[(10, note_on(64)), (100, note_on(67))]);
    assert_eq!(
        play(&mut rig, 64, 64),
        [(0, note_on(64)), (36, note_on(60))]
    );
    assert_eq!(w[0].losses(), Losses::ZERO);
    let mut lost = Losses::late(1);
    lost.refused = 1;
    assert_eq!(w[1].losses(), lost);
}

#[test]
fn an_end_the_output_refuses_is_sent_later_and_before_its_writers_next_note() {
    // Two writers with queues of 100: a rate of 2 * 2 * 100 = 400 events in any 64 frames.
    let (mut inlet, mut w) = writers(2, 100);
    let mut rig = NodeRig::<f32>::prepare(&mut inlet, config(64)).unwrap();
    // Fill the window: 200 events in frame 0 and 200 in frame 1.
    let mut played = 0;
    for (frame, first) in [(0, note_off(1)), (1, note_on(60))] {
        push(&mut w[0], &[(frame, first)]);
        push(&mut w[0], &vec![(frame, note_off(1)); 99]);
        push(&mut w[1], &vec![(frame, note_off(1)); 100]);
        played += play(&mut rig, frame, 1).len();
    }
    assert_eq!(played, 400);
    w[0].end_notes(Frame::new(2));
    push(&mut w[0], &[(2, note_on(60))]);
    push(&mut w[1], &[(2, note_on(64))]);
    assert_eq!(play(&mut rig, 2, 1), []);
    // The other writer goes on: its event is taken from its queue and the output refuses it.
    assert_eq!(w[1].losses(), Losses::refused(1));
    assert_eq!(play(&mut rig, 3, 61), []);
    assert_eq!(w[0].losses(), Losses::ZERO);
    // At frame 64 the events of frame 0 have left the window.
    assert_eq!(
        play(&mut rig, 64, 64),
        [(0, note_off(60)), (0, note_on(60))]
    );
    assert_eq!(w[0].losses(), Losses::late(1));
}

#[test]
fn ends_that_take_several_blocks_all_come_once_while_another_writer_goes_on() {
    // Two writers with queues of 4: a rate of 2 * 2 * 4 = 16 events in any 64 frames.
    let (mut inlet, mut w) = writers(2, 4);
    let mut rig = NodeRig::<f32>::prepare(&mut inlet, config(64)).unwrap();
    // The first writer holds 40 keys down, four more in each block.
    for block in 0..10_u8 {
        let frame = u64::from(block) * 64;
        let keys: Vec<_> = (0..4).map(|n| (frame, note_on(4 * block + n))).collect();
        push(&mut w[0], &keys);
        assert_eq!(play(&mut rig, frame, 64).len(), 4);
    }
    let offs = |offset: usize, keys: std::ops::Range<u8>| keys.map(move |k| (offset, note_off(k)));

    w[0].end_notes(Frame::new(672));
    push(&mut w[0], &[(672, note_on(100))]);
    push(&mut w[1], &[(640, note_on(110))]);
    // The other's event leaves room for 15 ends at offset 32.
    let mut expected = vec![(0, note_on(110))];
    expected.extend(offs(32, 0..15));
    assert_eq!(play(&mut rig, 640, 64), expected);
    // Those 15 are in the window until frame 736: one end now, then the other's event.
    push(&mut w[1], &[(736, note_on(111))]);
    let mut expected: Vec<_> = offs(0, 15..16).collect();
    expected.push((32, note_on(111)));
    assert_eq!(play(&mut rig, 704, 64), expected);
    push(&mut w[1], &[(800, note_on(112))]);
    let mut expected: Vec<_> = offs(0, 16..31).collect();
    expected.push((32, note_on(112)));
    assert_eq!(play(&mut rig, 768, 64), expected);
    // The last nine, then what the first writer wrote after its end.
    let mut expected: Vec<_> = offs(0, 31..40).collect();
    expected.push((0, note_on(100)));
    assert_eq!(play(&mut rig, 832, 64), expected);
    assert_eq!(play(&mut rig, 896, 64), []);
    assert_eq!(w[0].losses(), Losses::late(1));
    assert_eq!(w[1].losses(), Losses::ZERO);
}

#[test]
fn the_final_call_has_the_ends_of_every_writer_beyond_the_rate() {
    // Two writers with queues of 2: a rate of 8 events in any 64 frames, and 40 notes to end, more than the
    // rate twice over.
    let (mut inlet, mut w) = writers(2, 2);
    let mut rig = NodeRig::<f32>::prepare(&mut inlet, config(64)).unwrap();
    for block in 0..10_u8 {
        let frame = u64::from(block) * 64;
        for (writer, key) in w.iter_mut().zip([2 * block, 40 + 2 * block]) {
            push(writer, &[(frame, note_on(key)), (frame, note_on(key + 1))]);
        }
        assert_eq!(play(&mut rig, frame, 64).len(), 4);
    }
    let [port] = rig.declaration().event_outputs().indices().unwrap();
    let frames = Samples::new(64);
    let output = OutputFrame::new(Frame::new(640), Alignment::ZERO, Arrival::ZERO);
    rig.end(frames, output).unwrap();
    let ends: Vec<_> = rig
        .event_output(port)
        .events(frames)
        .iter()
        .map(|event| *event.value)
        .collect();
    let expected: Vec<_> = (0..20).chain(40..60).map(note_off).collect();
    assert_eq!(ends, expected);
}

#[test]
fn an_event_inlet_releases_the_notes_and_pedals_of_every_writer() {
    // The writers outlive the nodes: a dropped one ends its notes.
    let kept = RefCell::new(Vec::new());
    let got = removal_ends_what_it_started(
        || {
            let (inlet, mut w) = writers(2, 16);
            push(&mut w[0], &[(10, note_on(60))]);
            push(&mut w[1], &[(20, note_on(64)), (30, damper(127))]);
            kept.borrow_mut().append(&mut w);
            Box::new(inlet)
        },
        &Release::NotesOff { input: Vec::new() },
        2,
    )
    .unwrap();
    assert_eq!((got.over_the_wire, got.at_the_end), (2, 2));
    assert_eq!(got.others, [vec![damper(0)], vec![damper(0)]]);
}

#[test]
fn process_allocates_nothing_while_it_merges_and_ends_notes() {
    let (mut inlet, mut w) = writers(3, 32);
    let mut rig = NodeRig::<f32>::prepare(&mut inlet, config(64)).unwrap();
    for (n, writer) in w.iter_mut().enumerate() {
        let key = 60 + n as u8;
        push(writer, &[(n as u64, note_on(key)), (70, damper(127))]);
        writer.end_notes(Frame::new(130));
    }
    for start in (0..256).step_by(64) {
        let output = OutputFrame::new(
            Frame::new(start),
            Alignment::new(Samples::ZERO),
            Arrival::new(Samples::ZERO),
        );
        allocates_nothing(|| rig.run(Samples::new(64), output).unwrap());
    }
}

#[test]
fn several_writers_go_on_when_the_node_is_prepared_again() {
    let (mut inlet, mut w) = writers(2, 8);
    let first = NodeRig::<f32>::prepare(&mut inlet, config(64)).unwrap();
    assert_eq!(
        refusal(prepare_alone::<f32>(&mut inlet, &config(64))),
        InletError::AlreadyPrepared
    );
    drop(first);
    let mut rig = NodeRig::<f32>::prepare(&mut inlet, config(64)).unwrap();
    push(&mut w[0], &[(1, note_on(60))]);
    push(&mut w[1], &[(2, note_on(64))]);
    assert_eq!(play(&mut rig, 0, 64), [(1, note_on(60)), (2, note_on(64))]);
}

/// A Note Off and the lift of a pedal that the full queue refused end the writer's notes and
/// pedals when given up.
#[test]
fn giving_up_what_can_release_ends_the_writers_notes() {
    for refused in [note_off(60), damper(0)] {
        let (mut inlet, mut w) = writers(1, 2);
        let mut rig = NodeRig::<f32>::prepare(&mut inlet, config(64)).unwrap();
        push(&mut w[0], &[(0, note_on(60)), (1, damper(127))]);
        assert!(w[0].push(Frame::new(10), refused).is_err());
        w[0].give_up(Frame::new(10), refused);
        assert_eq!(
            play(&mut rig, 0, 64),
            [
                (0, note_on(60)),
                (1, damper(127)),
                (10, note_off(60)),
                (10, damper(0))
            ]
        );
    }
}

#[test]
fn giving_up_what_cannot_release_ends_nothing() {
    for refused in [note_on(61), damper(127)] {
        let (mut inlet, mut w) = writers(1, 1);
        let mut rig = NodeRig::<f32>::prepare(&mut inlet, config(64)).unwrap();
        push(&mut w[0], &[(0, note_on(60))]);
        assert!(w[0].push(Frame::new(10), refused).is_err());
        w[0].give_up(Frame::new(10), refused);
        assert_eq!(play(&mut rig, 0, 64), [(0, note_on(60))]);
    }
}
