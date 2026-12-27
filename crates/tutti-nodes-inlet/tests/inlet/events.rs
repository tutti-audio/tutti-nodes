//! The event inlet: each event at its frame's offset in its block, late ones at the earliest
//! offset open and counted, the rate's refusals counted, nothing allocated.

use crate::support::{config, note_on};
use assert_no_alloc::assert_no_alloc;
use std::sync::mpsc::TrySendError;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame};
use tutti_nodes_contract::midi::{first_address, midi1_ump, note_number};
use tutti_nodes_contract::releases_what_it_sounds;
use tutti_nodes_inlet::EventInlet;
use tutti_ump::Ump;
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_ump::midi1::{U7, channel_voice};
use tutti_units::{Frame, Losses, Samples};

/// One call of `frames` frames starting at output frame `start`; the offset and the note of each
/// event played.
fn play(rig: &mut NodeRig<f32>, start: u64, frames: usize) -> Vec<(usize, Ump)> {
    let [port] = rig.declaration().event_outputs().indices().unwrap();
    let output = OutputFrame::new(
        Frame::new(start),
        Alignment::new(Samples::ZERO),
        Arrival::new(Samples::ZERO),
    );
    rig.run(Samples::new(frames), output).unwrap();
    let frames = Samples::new(frames);
    rig.event_output(port)
        .events(frames)
        .iter()
        .map(|event| (event.offset.get(), *event.value))
        .collect()
}

#[test]
fn an_event_plays_at_the_offset_of_its_frame_in_the_block_that_holds_it() {
    let (mut inlet, mut writer) = EventInlet::new(16);
    let mut rig = NodeRig::<f32>::prepare(&mut inlet, config(64)).unwrap();
    for (frame, n) in [(3, 1), (3, 2), (40, 3), (64, 4), (130, 5)] {
        writer.push(Frame::new(frame), note_on(n)).unwrap();
    }
    assert_eq!(
        play(&mut rig, 0, 64),
        [(3, note_on(1)), (3, note_on(2)), (40, note_on(3))]
    );
    assert_eq!(play(&mut rig, 64, 64), [(0, note_on(4))]);
    assert_eq!(play(&mut rig, 128, 64), [(2, note_on(5))]);
    assert_eq!(play(&mut rig, 192, 64), []);
    assert_eq!(writer.losses(), Losses::ZERO);
}

#[test]
fn a_block_played_in_pieces_gives_each_event_its_frame_whatever_the_cut() {
    for cut in [1, 7, 16, 64] {
        let (mut inlet, mut writer) = EventInlet::new(16);
        let mut rig = NodeRig::<f32>::prepare(&mut inlet, config(64)).unwrap();
        for (frame, n) in [(5, 1), (20, 2), (63, 3)] {
            writer.push(Frame::new(frame), note_on(n)).unwrap();
        }
        let mut frames = Vec::new();
        for start in (0..64).step_by(cut) {
            for (offset, event) in play(&mut rig, start as u64, cut.min(64 - start)) {
                frames.push((start + offset, event));
            }
        }
        assert_eq!(
            frames,
            [(5, note_on(1)), (20, note_on(2)), (63, note_on(3))],
            "cut {cut}"
        );
    }
}

#[test]
fn an_event_past_its_frame_plays_at_the_first_offset_and_counts_as_late() {
    let (mut inlet, mut writer) = EventInlet::new(16);
    let mut rig = NodeRig::<f32>::prepare(&mut inlet, config(64)).unwrap();
    writer.push(Frame::new(10), note_on(1)).unwrap();
    writer.push(Frame::new(70), note_on(2)).unwrap();
    // The block starts at 100: the first two events are 90 and 30 frames late.
    let played = play(&mut rig, 100, 64);
    assert_eq!(played, [(0, note_on(1)), (0, note_on(2))]);
    assert_eq!(writer.losses(), Losses::late(2));
}

#[test]
fn an_event_before_the_one_ahead_of_it_plays_at_that_one_offset_and_counts_as_late() {
    let (mut inlet, mut writer) = EventInlet::new(16);
    let mut rig = NodeRig::<f32>::prepare(&mut inlet, config(64)).unwrap();
    writer.push(Frame::new(30), note_on(1)).unwrap();
    writer.push(Frame::new(20), note_on(2)).unwrap();
    assert_eq!(play(&mut rig, 0, 64), [(30, note_on(1)), (30, note_on(2))]);
    assert_eq!(writer.losses(), Losses::late(1));
}

#[test]
fn a_full_ring_refuses_a_push_and_returns_the_event() {
    let (_inlet, mut writer) = EventInlet::new(2);
    assert_eq!(writer.capacity(), 2);
    writer.push(Frame::new(0), note_on(1)).unwrap();
    writer.push(Frame::new(1), note_on(2)).unwrap();
    assert_eq!(writer.remaining_capacity(), 0);
    match writer.push(Frame::new(2), note_on(3)) {
        Err(TrySendError::Full((frame, event))) => {
            assert_eq!((frame, event), (Frame::new(2), note_on(3)));
        }
        other => panic!("not refused as full: {other:?}"),
    }
}

#[test]
fn events_the_port_rate_refuses_are_dropped_and_counted_as_refused() {
    // A ring of one event declares a rate of two in a window of 64 frames. Three events, each
    // due in its own block of 16 frames, fall in one window: the third is refused by the port.
    let (mut inlet, mut writer) = EventInlet::new(1);
    let mut rig = NodeRig::<f32>::prepare(&mut inlet, config(64)).unwrap();
    let mut played = Vec::new();
    for (start, n) in [(0, 1), (16, 2), (32, 3)] {
        writer.push(Frame::new(start + 1), note_on(n)).unwrap();
        played.push(play(&mut rig, start, 16));
    }
    assert_eq!(
        played,
        [vec![(1, note_on(1))], vec![(1, note_on(2))], vec![]]
    );
    assert_eq!(writer.losses(), Losses::refused(1));
}

#[test]
fn process_allocates_nothing_while_it_plays_events() {
    let (mut inlet, mut writer) = EventInlet::new(32);
    let mut rig = NodeRig::<f32>::prepare(&mut inlet, config(64)).unwrap();
    for n in 0..20 {
        writer.push(Frame::new(n * 10), note_on(n as u8)).unwrap();
    }
    let output = |start: u64| {
        OutputFrame::new(
            Frame::new(start),
            Alignment::new(Samples::ZERO),
            Arrival::new(Samples::ZERO),
        )
    };
    for start in (0..256).step_by(64) {
        assert_no_alloc(|| rig.run(Samples::new(64), output(start)).unwrap());
    }
}

#[test]
fn an_event_inlet_releases_the_notes_it_played() {
    let got = releases_what_it_sounds(
        || {
            let (inlet, mut writer) = EventInlet::new(16);
            for (frame, note) in [(10, 60), (20, 64), (30, 67)] {
                writer.push(Frame::new(frame), note_on(note)).unwrap();
            }
            let off = channel_voice::Message::note_off(note_number(67), U7::new(64).unwrap());
            writer
                .push(Frame::new(40), midi1_ump(first_address(), off))
                .unwrap();
            Box::new(inlet)
        },
        &[],
        2,
    );
    assert_eq!((got.over_the_wire, got.at_the_end), (2, 2));
}

#[test]
fn a_note_past_the_note_capacity_is_not_played_and_counts_as_refused() {
    let (inlet, mut writer) = EventInlet::new(16);
    let mut inlet = inlet.with_note_capacity(1);
    let mut rig = NodeRig::<f32>::prepare(&mut inlet, config(64)).unwrap();
    writer.push(Frame::new(3), note_on(60)).unwrap();
    writer.push(Frame::new(9), note_on(64)).unwrap();
    assert_eq!(play(&mut rig, 0, 64), [(3, note_on(60))]);
    assert_eq!(writer.losses(), Losses::refused(1));
}

#[test]
fn an_event_inlet_lifts_the_pedals_it_played() {
    let damper = |value| {
        let message = channel_voice::Message::ControlChange {
            controller: ControllerNumber::DAMPER_PEDAL,
            value: U7::new(value).unwrap(),
        };
        midi1_ump(first_address(), message)
    };
    let got = releases_what_it_sounds(
        || {
            let (inlet, mut writer) = EventInlet::new(16);
            writer.push(Frame::new(10), note_on(60)).unwrap();
            writer.push(Frame::new(20), damper(127)).unwrap();
            Box::new(inlet.with_note_capacity(1))
        },
        &[],
        2,
    );
    assert_eq!(got.others, [vec![damper(0)], vec![damper(0)]]);
}
