//! `Record`: what it keeps of a stream passed on, and the Note Offs it gives.

use assert_no_alloc::assert_no_alloc;
use tutti_midi_effects::NoteMap;
use tutti_midi1::U7;
use tutti_midi1::channel_voice;
use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::system::{Message as System, RealTime};
use tutti_ump::midi2::{ChannelVoice, ControlValue, Velocity};
use tutti_ump::sender::{Record, Relay};
use tutti_ump::{Group, Message, Ump};

use crate::common::{control, midi1, midi2, note, off, on};

/// Sends `packet` to an output that takes it, under the allocation gate.
fn send(sent: &mut Record, packet: Ump) -> bool {
    assert_no_alloc(|| sent.send(packet, |_| true))
}

fn ends(sent: &Record) -> Vec<Ump> {
    let mut offs = Vec::new();
    sent.for_each_release(|off| {
        offs.push(off);
        true
    });
    offs
}

/// The Note Off a MIDI 1.0 note is ended with: velocity 64.
fn end(number: u8) -> Ump {
    let velocity = U7::new(64).unwrap();
    midi1(channel_voice::Message::note_off(note(number), velocity))
}

#[test]
fn every_packet_is_offered_as_it_is_and_a_note_off_ends_one_note_on() {
    let mut sent = Record::new(4);
    let mut offered = Vec::new();
    // A Note Off with no Note On, two Note Ons of one key and one Note Off of it.
    for packet in [off(10), on(60), on(60), off(60)] {
        assert!(sent.send(packet, |p| {
            offered.push(p);
            true
        }));
    }
    assert_eq!(offered, [off(10), on(60), on(60), off(60)]);
    assert_eq!(ends(&sent), [end(60)]);
}

#[test]
fn a_note_is_ended_in_the_protocol_of_its_note_on() {
    let mut sent = Record::new(4);
    let played = midi2(ChannelVoice::note_on(note(64), Velocity::new(1)));
    assert!(send(&mut sent, played));
    assert_eq!(
        ends(&sent),
        [midi2(ChannelVoice::note_off(note(64), Velocity::CENTER))]
    );
}

#[test]
fn what_the_output_did_not_take_is_not_kept() {
    let mut sent = Record::new(4);
    assert!(!sent.send(on(60), |_| false));
    assert!(send(&mut sent, on(61)));
    // A refused Note Off leaves its note to end.
    assert!(!sent.send(off(61), |_| false));
    assert_eq!(ends(&sent), [end(61)]);
}

#[test]
fn a_note_on_past_the_capacity_is_not_offered() {
    let mut sent = Record::new(2);
    assert!(send(&mut sent, on(1)) && send(&mut sent, on(2)));
    let mut offered = 0;
    assert!(!sent.send(on(3), |_| {
        offered += 1;
        true
    }));
    assert_eq!(offered, 0);
    assert_eq!(ends(&sent), [end(1), end(2)]);
}

#[test]
fn all_notes_off_keeps_the_note_offs_and_gives_up_places_to_new_notes() {
    let mut sent = Record::new(2);
    assert!(send(&mut sent, on(1)) && send(&mut sent, on(2)));
    assert!(send(&mut sent, control(123, 0)));
    assert_eq!(ends(&sent), [end(1), end(2)]);
    assert!(send(&mut sent, on(3)));
    assert_eq!(ends(&sent), [end(2), end(3)]);
    assert!(send(&mut sent, on(4)));
    assert_eq!(ends(&sent), [end(3), end(4)]);
    assert!(!send(&mut sent, on(5)));
}

#[test]
fn a_system_reset_ends_the_notes_of_its_group() {
    let mut sent = Record::new(4);
    let other_group = |message| {
        let address = tutti_ump::Address {
            group: Group::new(1).unwrap(),
            channel: tutti_midi1::MidiChannel::new(0).unwrap(),
        };
        Ump::from(Message::midi1(address, message))
    };
    let velocity = |value| U7::new(value).unwrap();
    let other = other_group(channel_voice::Message::note_on(note(60), velocity(100)));
    assert!(send(&mut sent, on(1)) && send(&mut sent, other));
    let reset = Message::System(Group::MIN, System::RealTime(RealTime::Reset)).into();
    assert!(send(&mut sent, reset));
    let end_of_other = channel_voice::Message::note_off(note(60), velocity(64));
    assert_eq!(ends(&sent), [other_group(end_of_other)]);
    // A MIDI 1.0 Note On at velocity 0 is a Note Off.
    let zero = other_group(channel_voice::Message::NoteOn {
        note: note(60),
        velocity: U7::MIN,
    });
    assert!(send(&mut sent, zero));
    assert_eq!(ends(&sent), []);
}

/// A MIDI 2.0 Control Change of controller `number` on the first channel.
fn control2(number: u8, value: u32) -> Ump {
    let controller = ControllerNumber::new(number).unwrap();
    midi2(ChannelVoice::control_change(
        controller,
        ControlValue::new(value),
    ))
}

#[test]
fn a_pedal_left_down_is_lifted_after_the_note_offs_in_its_protocol() {
    let mut sent = Record::new(4);
    // The damper in MIDI 2.0, Sostenuto and Hold 2 in MIDI 1.0, and a note under them.
    for packet in [
        control2(64, u32::MAX),
        control(66, 127),
        control(69, 64),
        on(60),
    ] {
        assert!(send(&mut sent, packet));
    }
    assert_eq!(
        ends(&sent),
        [end(60), control2(64, 0), control(66, 0), control(69, 0)]
    );
}

#[test]
fn only_a_pedal_that_went_out_down_and_keeps_a_note_is_lifted() {
    let mut sent = Record::new(4);
    // Lifted again, never down, not taken by the output, and pedals that keep no note: the Soft
    // pedal and the Legato Footswitch.
    for packet in [control(64, 127), control(64, 63), control(66, 0)] {
        assert!(send(&mut sent, packet));
    }
    assert!(!sent.send(control(69, 127), |_| false));
    assert!(send(&mut sent, control(67, 127)) && send(&mut sent, control(68, 127)));
    assert_eq!(ends(&sent), []);
}

#[test]
fn reset_all_controllers_and_system_reset_leave_the_pedals_up() {
    let mut sent = Record::new(4);
    for pedal in [64, 66, 69] {
        assert!(send(&mut sent, control(pedal, 127)));
    }
    // RP-015 names the damper and Sostenuto; Hold 2 is lifted all the same.
    assert!(send(&mut sent, control(121, 0)));
    assert_eq!(ends(&sent), [control(69, 0)]);
    let reset = Message::System(Group::MIN, System::RealTime(RealTime::Reset)).into();
    assert!(send(&mut sent, reset));
    assert_eq!(ends(&sent), []);
}

#[test]
fn a_ledger_lifts_the_pedals_it_passed_on() {
    struct Same;
    impl NoteMap for Same {}
    let mut ledger = Relay::new(4);
    for packet in [control(64, 127), on(60)] {
        assert_no_alloc(|| ledger.send_mapped(packet, &Same, |_| true)).unwrap();
    }
    // One the output does not take is not down there.
    let _ = ledger.send_mapped(control(66, 127), &Same, |_| false);
    let mut ends = Vec::new();
    ledger.for_each_release(|packet| {
        ends.push(packet);
        true
    });
    assert_eq!(ends, [end(60), control(64, 0)]);
    assert_eq!(ledger.max_releases(), 4 + 3 * 256);
}
