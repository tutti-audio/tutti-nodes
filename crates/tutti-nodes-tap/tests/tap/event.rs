//! The event tap.

use crate::support::{event_input, rig, run};
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Waker};
use tutti_events::Timed;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_contract::midi::{first_address, midi1_ump};
use tutti_nodes_tap::{EventTap, EventTapReader, Pull, TapEvent, TapItem};
use tutti_rt_notify::Notifiers;
use tutti_ump::Ump;
use tutti_ump::midi1::U7;
use tutti_ump::midi1::channel_voice::{self, NoteNumber};
use tutti_units::{Frame, Losses, Samples};

/// A MIDI 1.0 note on of `note`, distinct for each note.
fn note_on(note: u32) -> Ump {
    let note = u8::try_from(note).ok().and_then(NoteNumber::new);
    let velocity = U7::new(64).expect("seven bits");
    let message = channel_voice::Message::note_on(note.expect("a note number"), velocity);
    midi1_ump(first_address(), message)
}

fn drain(reader: &mut EventTapReader) -> Vec<TapEvent> {
    let mut events = Vec::new();
    while let Pull::Ready(item) = reader.pull() {
        if let TapItem::Event(event) = item {
            events.push(event);
        }
    }
    events
}

fn send(rig: &mut tutti_graph_node::testing::NodeRig<f32>, events: &[(usize, u32)], frames: usize) {
    let port = event_input(rig);
    let slots = rig.event_input_mut(port);
    slots.clear();
    let mut writer = slots.events_mut(Samples::new(frames));
    for &(offset, n) in events {
        writer
            .push(Timed::new(Samples::new(offset), note_on(n)))
            .expect("the event fits");
    }
}

#[test]
fn events_come_out_with_the_output_frame_of_their_offset() {
    let (mut tap, mut reader) = EventTap::<f32>::new(64);
    let mut rig = rig(&mut tap);
    let mut seen = Vec::new();
    for (start, events) in [
        (0u64, vec![(0usize, 1u32), (5, 2), (5, 3)]),
        (16, vec![]),
        (32, vec![(15, 4)]),
        (1000, vec![(0, 5), (7, 6)]),
    ] {
        send(&mut rig, &events, 16);
        run(&mut rig, 16, start);
        seen.extend(drain(&mut reader));
    }
    let event_at = |frame, n| TapEvent {
        frame: Frame::new(frame),
        event: note_on(n),
    };
    assert_eq!(
        seen,
        [
            event_at(0, 1),
            event_at(5, 2),
            event_at(5, 3),
            event_at(47, 4),
            event_at(1000, 5),
            event_at(1007, 6)
        ]
    );
    assert_eq!(reader.losses(), Losses::ZERO);
}

#[test]
fn a_full_ring_loses_exactly_the_newest_events_and_counts_them() {
    let (mut tap, mut reader) = EventTap::<f32>::new(3);
    let mut rig = rig(&mut tap);
    // Five events against room for three: the first three come in, the last two are lost.
    send(&mut rig, &[(0, 1), (2, 2), (4, 3), (6, 4), (8, 5)], 16);
    run(&mut rig, 16, 100);
    assert_eq!(reader.losses(), Losses::lost(2));
    let event = |frame, n| {
        Pull::Ready(TapItem::Event(TapEvent {
            frame: Frame::new(frame),
            event: note_on(n),
        }))
    };
    assert_eq!(reader.pull(), event(100, 1));
    assert_eq!(reader.pull(), event(102, 2));
    assert_eq!(reader.pull(), event(104, 3));
    let lost = TapItem::Lost {
        from: Frame::new(106),
    };
    assert_eq!(reader.pull(), Pull::Ready(lost));
    assert_eq!(reader.pull(), Pull::Starved);
    assert_eq!(reader.end_frame(), Some(Frame::new(116)));
    // The ring has room again for the next block.
    send(&mut rig, &[(1, 6)], 16);
    run(&mut rig, 16, 116);
    assert_eq!(
        drain(&mut reader),
        [TapEvent {
            frame: Frame::new(117),
            event: note_on(6)
        }]
    );
    assert_eq!(reader.losses(), Losses::lost(2));
}

#[test]
fn a_read_answers_starved_until_the_tap_is_gone_and_ended_after() {
    let (mut tap, mut reader) = EventTap::<f32>::new(4);
    let mut rig = rig(&mut tap);
    assert_eq!(reader.pull(), Pull::Starved);
    assert_eq!(reader.end_frame(), None);
    send(&mut rig, &[(3, 9)], 8);
    run(&mut rig, 8, 0);
    drop(rig);
    drop(tap);
    assert_eq!(
        reader.pull(),
        Pull::Ready(TapItem::Event(TapEvent {
            frame: Frame::new(3),
            event: note_on(9)
        }))
    );
    assert_eq!(reader.pull(), Pull::Ended);
    assert_eq!(reader.end_frame(), Some(Frame::new(8)));
}

/// A queue that stays full says once that something was lost, from the first one on, and again
/// only after an event has come in.
#[test]
fn a_loss_that_goes_on_is_said_once() {
    let (mut tap, mut reader) = EventTap::<f32>::new(1);
    let mut rig = rig(&mut tap);
    send(&mut rig, &[(0, 1), (2, 2)], 16);
    run(&mut rig, 16, 0);
    send(&mut rig, &[(1, 3)], 16);
    run(&mut rig, 16, 16);
    assert_eq!(reader.losses(), Losses::lost(2));
    let event = |frame, n| {
        Pull::Ready(TapItem::Event(TapEvent {
            frame: Frame::new(frame),
            event: note_on(n),
        }))
    };
    assert_eq!(reader.pull(), event(0, 1));
    let lost = TapItem::Lost {
        from: Frame::new(2),
    };
    assert_eq!(reader.pull(), Pull::Ready(lost));
    assert_eq!(reader.pull(), Pull::Starved);
    assert_eq!(reader.end_frame(), Some(Frame::new(32)));

    send(&mut rig, &[(4, 4), (5, 5)], 16);
    run(&mut rig, 16, 32);
    assert_eq!(reader.pull(), event(36, 4));
    let lost = TapItem::Lost {
        from: Frame::new(37),
    };
    assert_eq!(reader.pull(), Pull::Ready(lost));
}

#[test]
fn an_event_tap_is_called_every_block_even_with_no_event() {
    let (mut tap, _reader) = EventTap::<f32>::new(4);
    let mut rig = rig(&mut tap);
    rig.honour_idle(true);
    for block in 0..5u64 {
        send(&mut rig, &[], 8);
        run(&mut rig, 8, block * 8);
        assert!(!rig.is_skipped(), "block {block} is called");
    }
}

#[test]
fn an_event_tap_prepared_again_is_refused_while_alive_and_goes_on_after_the_drop() {
    let (mut tap, mut reader) = EventTap::<f32>::new(8);
    let config = crate::support::config();
    let first = prepare_alone(&mut tap, &config).expect("the first prepare");
    let refused = prepare_alone(&mut tap, &config)
        .err()
        .expect("the second prepare is refused");
    assert!(
        refused.to_string().contains("one processor at a time"),
        "{refused}"
    );
    drop(first);
    let mut rig = rig(&mut tap);
    send(&mut rig, &[(2, 7)], 8);
    run(&mut rig, 8, 50);
    assert_eq!(
        drain(&mut reader),
        [TapEvent {
            frame: Frame::new(52),
            event: note_on(7)
        }]
    );
}

#[test]
fn a_block_with_events_notifies_and_one_without_does_not() {
    let (notifiers, _tick) = Notifiers::new();
    let (notifier, mut listener) = notifiers.notifier();
    let mut notified = || {
        let mut cx = Context::from_waker(Waker::noop());
        pin!(listener.notified()).poll(&mut cx).is_ready()
    };
    let (tap, mut reader) = EventTap::<f32>::new(1);
    let mut tap = tap.with_notifier(notifier);
    let mut rig = rig(&mut tap);
    send(&mut rig, &[], 16);
    run(&mut rig, 16, 0);
    assert!(!notified());
    // One that fits, and then one a full ring refuses: its loss is news too.
    for (start, lost) in [(16, 0), (32, 1)] {
        send(&mut rig, &[(3, 1)], 16);
        run(&mut rig, 16, start);
        assert!(notified());
        assert_eq!(reader.losses(), Losses::lost(lost));
    }
    assert_eq!(drain(&mut reader).len(), 1);
    send(&mut rig, &[], 16);
    run(&mut rig, 16, 48);
    assert!(!notified());
}

/// A reader that takes some of a full queue while the loss goes on hears of it once: what comes
/// in no room is left is the same loss.
#[test]
fn a_loss_read_partway_is_not_said_again() {
    let (mut tap, mut reader) = EventTap::<f32>::new(2);
    let mut rig = rig(&mut tap);
    send(&mut rig, &[(0, 1), (2, 2), (4, 3)], 16);
    run(&mut rig, 16, 0);
    let event = |frame, n| {
        Pull::Ready(TapItem::Event(TapEvent {
            frame: Frame::new(frame),
            event: note_on(n),
        }))
    };
    assert_eq!(reader.pull(), event(0, 1));
    send(&mut rig, &[(1, 4), (3, 5)], 16);
    run(&mut rig, 16, 16);
    assert_eq!(reader.pull(), event(2, 2));
    let lost = TapItem::Lost {
        from: Frame::new(4),
    };
    assert_eq!(reader.pull(), Pull::Ready(lost));
    assert_eq!(reader.pull(), Pull::Starved);
    assert_eq!(reader.losses(), Losses::lost(3));
}
