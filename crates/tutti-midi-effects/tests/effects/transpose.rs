//! [`Transpose`] and the rules of the ledger under it.

use tutti_midi_effects::{Counts, Transpose, Transposition};
use tutti_midi1::channel_voice;
use tutti_midi1::parameter_number::Rpn;
use tutti_midi1::{U7, system};
use tutti_ump::midi2::{
    Attribute, BendValue, ChannelVoice, ControlValue, PerNoteManagement, Pitch,
    RegisteredPerNoteController, Velocity,
};
use tutti_ump::reserved::MaybeReserved;
use tutti_ump::{Group, Message, Ump};
use tutti_units::Losses;

use crate::common::*;

#[test]
fn a_note_off_ends_what_its_note_on_started_after_the_shift_changed() {
    let mut transpose = Transpose::new(8, Transposition(5));
    let mut out = Out::new();
    out.receive(&mut transpose, on(60));
    transpose.set_settings(Transposition(-7));
    out.receive(&mut transpose, off(60));
    assert_eq!(out.drain(), [on(65), off(65)]);
}

#[test]
fn two_strikes_of_one_key_end_oldest_first_each_on_its_own_note() {
    let mut transpose = Transpose::new(8, Transposition(2));
    let mut out = Out::new();
    out.receive(&mut transpose, on(60));
    transpose.set_settings(Transposition(4));
    out.receive(&mut transpose, on(60));
    out.drain();
    out.receive(&mut transpose, off(60));
    assert_eq!(out.drain(), [off(62)]);
    out.receive(&mut transpose, off(60));
    assert_eq!(out.drain(), [off(64)]);
}

#[test]
fn inputs_on_one_output_note_end_it_only_with_the_last_one() {
    let mut transpose = Transpose::new(8, Transposition(2));
    let mut out = Out::new();
    out.receive(&mut transpose, on(60));
    transpose.set_settings(Transposition(0));
    out.receive(&mut transpose, on(62));
    // Each Note On is sent.
    assert_eq!(out.drain(), [on(62), on(62)]);
    assert_eq!(transpose.counts().collisions, 1);
    out.receive(&mut transpose, off(60));
    assert_eq!(out.drain(), []);
    // One Note Off for each Note On, once no input note is down.
    out.receive(&mut transpose, off(62));
    assert_eq!(out.drain(), [off(62), off(62)]);
}

#[test]
fn a_note_on_zero_velocity_is_the_note_off_and_stays_one() {
    let mut transpose = Transpose::new(8, Transposition(1));
    let mut out = Out::new();
    let zero = |n| midi1(channel_voice::Message::note_on(note(n), U7::MIN));
    out.receive(&mut transpose, on(60));
    out.receive(&mut transpose, zero(60));
    assert_eq!(out.drain(), [on(61), zero(61)]);
}

#[test]
fn a_full_ledger_refuses_a_note_and_counts_it() {
    let mut transpose = Transpose::new(2, Transposition(1));
    let mut out = Out::new();
    for n in [60, 61, 62] {
        out.receive(&mut transpose, on(n));
    }
    assert_eq!(out.drain(), [on(61), on(62)]);
    assert_eq!(transpose.counts().refused_notes, Losses::refused(1));
    // The refused note's Note Off matches nothing and is not sent.
    out.receive(&mut transpose, off(62));
    assert_eq!(out.drain(), []);
    assert_eq!(transpose.counts().unmatched_note_offs, 1);
    out.receive(&mut transpose, off(60));
    out.receive(&mut transpose, on(63));
    assert_eq!(out.drain(), [off(61), on(64)]);
}

#[test]
fn a_refused_note_off_is_kept_counted_once_and_sent_later() {
    let mut transpose = Transpose::new(8, Transposition(0));
    let mut out = Out::new();
    out.receive(&mut transpose, on(60));
    out.drain();
    out.take_only(0);
    out.receive(&mut transpose, off(60));
    out.flush(&mut transpose);
    assert_eq!(out.drain(), []);
    assert_eq!(transpose.pending(), 1);
    assert_eq!(transpose.counts().late_note_offs, Losses::late(1));
    out.take_only(usize::MAX);
    out.flush(&mut transpose);
    assert_eq!(out.drain(), [off(60)]);
    assert_eq!(transpose.pending(), 0);
    out.flush(&mut transpose);
    assert_eq!(out.drain(), []);
}

#[test]
fn a_pending_note_off_goes_before_a_new_note_on_of_its_note() {
    let mut transpose = Transpose::new(8, Transposition(0));
    let mut out = Out::new();
    out.receive(&mut transpose, on(60));
    out.take_only(0);
    out.receive(&mut transpose, off(60));
    out.drain();
    // Still refused: the new note is refused too, so the late Note Off cannot end it.
    out.receive(&mut transpose, on(60));
    assert_eq!(transpose.counts().refused_notes, Losses::refused(1));
    out.take_only(usize::MAX);
    out.receive(&mut transpose, on(60));
    assert_eq!(out.drain(), [off(60), on(60)]);
}

#[test]
fn a_refused_note_on_has_no_note_off() {
    let mut transpose = Transpose::new(8, Transposition(0));
    let mut out = Out::new();
    out.take_only(0);
    out.receive(&mut transpose, on(60));
    out.take_only(usize::MAX);
    out.receive(&mut transpose, off(60));
    assert_eq!(out.drain(), []);
    assert_eq!(transpose.counts().refused_notes, Losses::refused(1));
    assert_eq!(transpose.counts().unmatched_note_offs, 0);
}

#[test]
fn a_note_out_of_range_is_dropped_with_its_messages() {
    let mut transpose = Transpose::new(8, Transposition(10));
    let mut out = Out::new();
    let pressure = |n| {
        midi1(channel_voice::Message::PolyphonicKeyPressure {
            note: note(n),
            pressure: U7::new(9).unwrap(),
        })
    };
    out.receive(&mut transpose, on(120));
    out.receive(&mut transpose, pressure(120));
    // The note would be in range now: what was dropped stays dropped.
    transpose.set_settings(Transposition(0));
    out.receive(&mut transpose, pressure(120));
    out.receive(&mut transpose, off(120));
    assert_eq!(out.drain(), []);
    assert_eq!(
        transpose.counts(),
        Counts {
            dropped_notes: 1,
            dropped_messages: 2,
            ..Counts::default()
        }
    );
    transpose.set_settings(Transposition(-10));
    out.receive(&mut transpose, on(9));
    out.receive(&mut transpose, on(10));
    assert_eq!(out.drain(), [on(0)]);
}

#[test]
fn every_per_note_message_follows_its_note() {
    let mut transpose = Transpose::new(8, Transposition(3));
    let mut out = Out::new();
    let messages = |n| {
        [
            midi2(ChannelVoice::PolyPressure {
                note: note(n),
                value: ControlValue::new(7),
            }),
            midi2(ChannelVoice::PerNotePitchBend {
                note: note(n),
                value: BendValue::CENTER,
            }),
            midi2(ChannelVoice::RegisteredPerNoteController {
                note: note(n),
                controller: MaybeReserved::Value(RegisteredPerNoteController::Volume),
                value: ControlValue::new(8),
            }),
            midi2(ChannelVoice::AssignablePerNoteController {
                note: note(n),
                controller: 200,
                value: ControlValue::new(9),
            }),
            midi2(ChannelVoice::PerNoteManagement {
                note: note(n),
                management: PerNoteManagement::DetachAndReset,
            }),
        ]
    };
    out.receive(&mut transpose, on(60));
    out.drain();
    transpose.set_settings(Transposition(-3));
    for packet in messages(60) {
        out.receive(&mut transpose, packet);
    }
    assert_eq!(out.drain(), messages(63));
    // A key with no note goes where a note of it would.
    for packet in messages(70) {
        out.receive(&mut transpose, packet);
    }
    assert_eq!(out.drain(), messages(67));
}

#[test]
fn a_message_after_the_note_off_goes_to_the_note_that_was_released() {
    let mut transpose = Transpose::new(8, Transposition(2));
    let mut out = Out::new();
    let bend = |n| {
        midi2(ChannelVoice::PerNotePitchBend {
            note: note(n),
            value: BendValue::CENTER,
        })
    };
    out.receive(&mut transpose, on(60));
    transpose.set_settings(Transposition(0));
    out.receive(&mut transpose, on(62));
    // Note 60 is up, and still sounds note 62 with the other input.
    out.receive(&mut transpose, off(60));
    out.drain();
    out.receive(&mut transpose, bend(60));
    assert_eq!(out.drain(), [bend(62)]);
}

#[test]
fn portamento_control_names_the_note_its_key_became() {
    let mut transpose = Transpose::new(8, Transposition(2));
    let mut out = Out::new();
    out.receive(&mut transpose, on(60));
    out.drain();
    transpose.set_settings(Transposition(5));
    out.receive(&mut transpose, control(84, 60));
    out.receive(&mut transpose, control(84, 40));
    assert_eq!(out.drain(), [control(84, 62), control(84, 45)]);
    // MIDI 2.0 keeps the key in the top 7 bits, and the rest is left alone.
    let glide = |n: u32| {
        midi2(ChannelVoice::ControlChange {
            controller: tutti_midi1::control_change::ControllerNumber::PORTAMENTO_CONTROL,
            value: ControlValue::new((n << 25) | 0x1234),
        })
    };
    out.receive(&mut transpose, glide(40));
    assert_eq!(out.drain(), [glide(45)]);
}

#[test]
fn the_pitches_a_note_is_told_move_with_it() {
    let mut transpose = Transpose::new(8, Transposition(2));
    let mut out = Out::new();
    let tuning = |n, pitch: Pitch| {
        midi2(ChannelVoice::RegisteredPerNoteController {
            note: note(n),
            controller: MaybeReserved::Value(RegisteredPerNoteController::Pitch7_25),
            value: ControlValue::new(pitch.q7_25()),
        })
    };
    let release = |n, pitch| {
        midi2(ChannelVoice::NoteOff {
            note: note(n),
            velocity: Velocity::new(5),
            attribute: Attribute::Pitch7_9(Pitch::from(note(pitch))),
        })
    };
    // Note number 10 as an index, at the pitch of note 70 and a quarter tone.
    let quarter = 1 << 23;
    out.receive(&mut transpose, on_at_pitch(10, 70));
    out.receive(
        &mut transpose,
        tuning(10, Pitch::from_q7_25((70 << 25) + quarter)),
    );
    transpose.set_settings(Transposition(-2));
    out.receive(&mut transpose, release(10, 70));
    assert_eq!(
        out.drain(),
        [
            on_at_pitch(12, 72),
            tuning(12, Pitch::from_q7_25((72 << 25) + quarter)),
            release(12, 72),
        ]
    );
}

#[test]
fn a_told_pitch_out_of_range_drops_what_tells_it() {
    let mut transpose = Transpose::new(8, Transposition(2));
    let mut out = Out::new();
    out.receive(&mut transpose, on_at_pitch(10, 126));
    assert_eq!(transpose.counts().dropped_notes, 1);
    out.receive(
        &mut transpose,
        midi2(ChannelVoice::RegisteredPerNoteController {
            note: note(11),
            controller: MaybeReserved::Value(RegisteredPerNoteController::Pitch7_25),
            value: ControlValue::new(u32::MAX),
        }),
    );
    assert_eq!(transpose.counts().dropped_messages, 1);
    assert_eq!(out.drain(), []);
}

#[test]
fn each_packet_keeps_its_protocol_group_and_channel() {
    let mut transpose = Transpose::new(8, Transposition(1));
    let mut out = Out::new();
    let at = |n, two: bool| {
        let address = tutti_ump::Address {
            group: Group::new(3).unwrap(),
            channel: channel(9),
        };
        Ump::from(if two {
            Message::midi2(address, ChannelVoice::note_on(note(n), Velocity::new(0)))
        } else {
            Message::midi1(
                address,
                channel_voice::Message::note_on(note(n), U7::new(1).unwrap()),
            )
        })
    };
    out.receive(&mut transpose, at(60, true));
    out.receive(&mut transpose, at(70, false));
    assert_eq!(out.drain(), [at(61, true), at(71, false)]);
}

#[test]
fn what_is_not_about_a_note_passes_unchanged() {
    let mut transpose = Transpose::new(8, Transposition(12));
    let mut out = Out::new();
    let packets = [
        control(7, 90),
        midi1(channel_voice::Message::PitchBend(
            tutti_midi1::U14::new(5).unwrap(),
        )),
        midi2(ChannelVoice::RegisteredController {
            controller: Rpn::PITCH_BEND_SENSITIVITY,
            value: ControlValue::new(3),
        }),
        Ump::from(Message::System(
            Group::MIN,
            system::Message::RealTime(system::RealTime::TimingClock),
        )),
        // A Utility message, which has no Group, and a reserved message type.
        Ump::masked([0x0020_1234, 0, 0, 0]),
        Ump::masked([0x6000_0001, 0, 0, 0]),
    ];
    for packet in packets {
        out.receive(&mut transpose, packet);
    }
    assert_eq!(out.drain(), packets);
}

#[test]
fn all_notes_off_ends_what_is_sounding_on_its_channel() {
    for controller in [120, 123, 124, 125, 126, 127] {
        let mut transpose = Transpose::new(8, Transposition(1));
        let mut out = Out::new();
        let elsewhere = Ump::from(Message::midi1(
            channel(1),
            channel_voice::Message::note_on(note(50), U7::new(1).unwrap()),
        ));
        out.receive(&mut transpose, on(60));
        out.receive(&mut transpose, elsewhere);
        out.drain();
        out.receive(&mut transpose, control(controller, 0));
        let ended = midi1(channel_voice::Message::note_off(
            note(61),
            U7::new(64).unwrap(),
        ));
        assert_eq!(out.drain(), [control(controller, 0), ended]);
        // Its own Note Off, if it comes, has nothing left to end.
        out.receive(&mut transpose, off(60));
        assert_eq!(out.drain(), []);
    }
}

#[test]
fn a_system_reset_and_release_all_end_every_note_in_its_own_protocol() {
    let mut transpose = Transpose::new(8, Transposition(1));
    let mut out = Out::new();
    let reset = Ump::from(Message::System(
        Group::MIN,
        system::Message::RealTime(system::RealTime::Reset),
    ));
    out.receive(&mut transpose, on_at_pitch(10, 60));
    out.drain();
    out.receive(&mut transpose, reset);
    let ended = midi2(ChannelVoice::note_off(note(11), Velocity::CENTER));
    assert_eq!(out.drain(), [reset, ended]);
    out.receive(&mut transpose, on(60));
    out.drain();
    out.release_all(&mut transpose);
    assert_eq!(
        out.drain(),
        [midi1(channel_voice::Message::note_off(
            note(61),
            U7::new(64).unwrap()
        ))]
    );
}
