//! `SentNotes`: what it keeps of a stream passed on, and the Note Offs it gives.

use assert_no_alloc::assert_no_alloc;
use tutti_midi_effects::SentNotes;
use tutti_midi1::channel_voice;
use tutti_midi1::system::{Message as System, RealTime};
use tutti_ump::midi2::{ChannelVoice, Velocity};
use tutti_ump::{Group, Message, Ump};

use crate::common::{control, midi2, note, off, on};

/// Sends `packet` to an output that takes it, under the allocation gate.
fn send(sent: &mut SentNotes, packet: Ump) -> bool {
    assert_no_alloc(|| sent.send(packet, |_| true))
}

fn ends(sent: &SentNotes) -> Vec<Ump> {
    let mut offs = Vec::new();
    sent.note_offs(|off| {
        offs.push(off);
        true
    });
    offs
}

/// The Note Off a MIDI 1.0 note is ended with: velocity 64.
fn end(number: u8) -> Ump {
    Ump::masked([0x2080_0040 | u32::from(number) << 8, 0, 0, 0])
}

#[test]
fn every_packet_is_offered_as_it_is_and_a_note_off_ends_one_note_on() {
    let mut sent = SentNotes::new(4);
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
    let mut sent = SentNotes::new(4);
    let played = midi2(ChannelVoice::note_on(note(64), Velocity::new(1)));
    assert!(send(&mut sent, played));
    assert_eq!(
        ends(&sent),
        [midi2(ChannelVoice::note_off(note(64), Velocity::CENTER))]
    );
}

#[test]
fn what_the_output_did_not_take_is_not_kept() {
    let mut sent = SentNotes::new(4);
    assert!(!sent.send(on(60), |_| false));
    assert!(send(&mut sent, on(61)));
    // A refused Note Off leaves its note to end.
    assert!(!sent.send(off(61), |_| false));
    assert_eq!(ends(&sent), [end(61)]);
}

#[test]
fn a_note_on_past_the_capacity_is_not_offered() {
    let mut sent = SentNotes::new(2);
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
    let mut sent = SentNotes::new(2);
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
    let mut sent = SentNotes::new(4);
    let other = Ump::masked([0x2190_3C64, 0, 0, 0]);
    assert!(send(&mut sent, on(1)) && send(&mut sent, other));
    let reset = Message::System(Group::MIN, System::RealTime(RealTime::Reset)).into();
    assert!(send(&mut sent, reset));
    assert_eq!(ends(&sent), [Ump::masked([0x2180_3C40, 0, 0, 0])]);
    // A MIDI 1.0 Note On at velocity 0 is a Note Off.
    let zero = Ump::from(Message::midi1(
        tutti_ump::Address {
            group: Group::new(1).unwrap(),
            channel: tutti_midi1::MidiChannel::new(0).unwrap(),
        },
        channel_voice::Message::NoteOn {
            note: note(60),
            velocity: tutti_midi1::U7::MIN,
        },
    ));
    assert!(send(&mut sent, zero));
    assert_eq!(ends(&sent), []);
}
