//! The translations, in a graph: the round trips M2-104 Appendix D.2 and D.3 define, the figures
//! of each, and the Data Entry a timeout sends.

use tutti_nodes_contract::midi::note_number;
use tutti_nodes_midi::{ToMidi1, ToMidi2, Translation};
use tutti_ump::midi1::channel_voice;
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_ump::midi1::parameter_number::Rpn;
use tutti_ump::midi1::system::{self, RealTime};
use tutti_ump::midi2::{Bank, BendValue, ChannelVoice, ControlValue, PerNoteManagement, Velocity};
use tutti_ump::{Group, Message, Ump};
use tutti_units::{Losses, Seconds};

use crate::support::{Chain, cc, on, on2, one, seven, two};

fn both() -> (Chain, tutti_nodes_midi::ToMidi1Readings) {
    let (up, _) = ToMidi2::new(Seconds::new(0.1));
    let (down, readings) = ToMidi1::new(Translation::Default);
    (
        Chain::new(vec![Box::new(up), Box::new(down)], 1024),
        readings,
    )
}

/// Every message of a MIDI 1.0 stream comes back as it was, the Control Changes of a Registered
/// Controller and the Bank Select of a Program Change among them (D.3 then D.2).
#[test]
fn a_midi1_stream_comes_back_from_midi2_as_it_was() {
    let mut sent: Vec<Ump> = Vec::new();
    for value in 0..128u8 {
        sent.push(cc(1, value));
        sent.push(on(60, value.max(1)));
        sent.push(one(
            0,
            channel_voice::Message::note_off(note_number(60), seven(value)),
        ));
        sent.push(one(
            0,
            channel_voice::Message::ChannelPressure(seven(value)),
        ));
    }
    for bend in [0, 1, 0x1FFF, 0x2000, 0x2001, 0x3FFF] {
        let bend = tutti_ump::midi1::U14::new(bend).unwrap();
        sent.push(one(3, channel_voice::Message::PitchBend(bend)));
    }
    sent.extend([cc(101, 0), cc(100, 0), cc(6, 12), cc(38, 34)]);
    sent.extend([cc(0, 5), cc(32, 6)]);
    sent.push(one(0, channel_voice::Message::ProgramChange(seven(9))));
    let (mut chain, readings) = both();
    for (frame, &packet) in (0..).zip(&sent) {
        chain.send(frame, packet);
    }
    let heard: Vec<Ump> = chain.render(2).into_iter().map(|(_, e)| e).collect();
    assert_eq!(heard, sent);
    assert_eq!(readings.losses().untranslatable, Losses::ZERO);
}

/// A MIDI 1.0 Note On at velocity 0 is a Note Off of velocity 0x8000 in MIDI 2.0 (D.3.1), which is
/// velocity 64 back.
#[test]
fn a_note_on_at_velocity_0_comes_back_as_a_note_off_of_velocity_64() {
    let (mut chain, _) = both();
    chain.send(0, on(60, 0));
    let off = one(
        0,
        channel_voice::Message::note_off(note_number(60), seven(64)),
    );
    assert_eq!(chain.render(1), [(0, off)]);
}

/// A MIDI 2.0 value that is a scaled 7-bit one comes back from MIDI 1.0 as it was (M2-115
/// section 3).
#[test]
fn a_scaled_midi2_value_comes_back_from_midi1_as_it_was() {
    let (down, _) = ToMidi1::new(Translation::Default);
    let (up, _) = ToMidi2::new(Seconds::new(0.1));
    let mut chain = Chain::new(vec![Box::new(down), Box::new(up)], 1024);
    let mut sent = Vec::new();
    for value in 1..128u8 {
        let velocity = Velocity::from(seven(value));
        sent.push(on2(60, velocity.get()));
        sent.push(two(
            0,
            ChannelVoice::control_change(
                ControllerNumber::new(7).unwrap(),
                ControlValue::from(seven(value)),
            ),
        ));
    }
    sent.push(two(0, ChannelVoice::PitchBend(BendValue::new(0x8000_0000))));
    sent.push(two(
        0,
        ChannelVoice::RegisteredController {
            controller: Rpn::PITCH_BEND_SENSITIVITY,
            value: ControlValue::new(12 << 25),
        },
    ));
    sent.push(two(
        0,
        ChannelVoice::ProgramChange {
            program: seven(9),
            bank: Some(Bank {
                msb: seven(5),
                lsb: seven(6),
            }),
        },
    ));
    for (frame, &packet) in (0..).zip(&sent) {
        chain.send(frame, packet);
    }
    let heard: Vec<Ump> = chain.render(2).into_iter().map(|(_, e)| e).collect();
    assert_eq!(heard, sent);
}

#[test]
fn a_midi2_velocity_of_0_is_velocity_1_in_midi1() {
    let (node, _) = ToMidi1::new(Translation::Default);
    let mut chain = Chain::new(vec![Box::new(node)], 64);
    chain.send(0, on2(60, 0));
    assert_eq!(chain.render(1), [(0, on(60, 1))]);
}

/// D.2.8: the per-note controllers and bend, Per-Note Management and the relative controllers have
/// no MIDI 1.0 form. A packet that is no channel voice message belongs to neither protocol.
#[test]
fn what_has_no_midi1_form_is_counted_and_what_has_no_protocol_passes() {
    let (node, readings) = ToMidi1::new(Translation::Default);
    let mut chain = Chain::new(vec![Box::new(node)], 64);
    let note = note_number(60);
    let gone = [
        ChannelVoice::PerNotePitchBend {
            note,
            value: BendValue::new(1),
        },
        ChannelVoice::PerNoteManagement {
            note,
            management: PerNoteManagement::Reset,
        },
        ChannelVoice::RelativeRegisteredController {
            controller: Rpn::PITCH_BEND_SENSITIVITY,
            data: 1,
        },
    ];
    for (frame, voice) in (0..).zip(gone) {
        chain.send(frame, two(0, voice));
    }
    let clock: Ump =
        Message::System(Group::MIN, system::Message::RealTime(RealTime::TimingClock)).into();
    chain.send(10, clock);
    chain.send(11, on(60, 5));
    assert_eq!(chain.render(1), [(10, clock), (11, on(60, 5))]);
    assert_eq!(readings.losses().untranslatable, Losses::refused(3));
    assert_eq!(readings.losses().messages, Losses::ZERO);
}

/// The pitch bend range 12 semitones and 0 cents, as the Registered Controller it is in MIDI 2.0.
fn bend_range(cents: u8) -> Ump {
    two(
        0,
        ChannelVoice::RegisteredController {
            controller: Rpn::PITCH_BEND_SENSITIVITY,
            value: ControlValue::from_registered(
                Rpn::PITCH_BEND_SENSITIVITY.index(),
                tutti_ump::midi1::U14::from_msb_lsb(seven(12), seven(cents)),
            ),
        },
    )
}

/// D.3.3: a CC 6 with no CC 38 after it is sent with an LSB of 0, here at the frame the timeout of
/// 10 ms ends: 480 frames at 48 kHz.
#[test]
fn a_data_entry_with_no_lsb_is_sent_at_the_end_of_its_timeout() {
    let (node, readings) = ToMidi2::new(Seconds::new(0.01));
    let mut chain = Chain::new(vec![Box::new(node)], 64);
    chain.send(100, cc(101, 0));
    chain.send(100, cc(100, 0));
    chain.send(200, cc(6, 12));
    assert_eq!(chain.render(3), [(680, bend_range(0))]);
    assert_eq!(readings.losses(), Losses::ZERO);
}

#[test]
fn a_data_entry_completed_in_time_is_sent_once() {
    let (node, _) = ToMidi2::new(Seconds::new(0.01));
    let mut chain = Chain::new(vec![Box::new(node)], 64);
    chain.send(0, cc(101, 0));
    chain.send(0, cc(100, 0));
    chain.send(200, cc(6, 12));
    chain.send(679, cc(38, 34));
    assert_eq!(chain.render(4), [(679, bend_range(34))]);
}

#[test]
fn a_data_entry_a_reset_all_controllers_discards_is_counted_and_never_sent() {
    let (node, readings) = ToMidi2::new(Seconds::new(0.01));
    let mut chain = Chain::new(vec![Box::new(node)], 64);
    chain.send(0, cc(101, 0));
    chain.send(0, cc(100, 0));
    chain.send(1, cc(6, 12));
    chain.send(2, cc(121, 0));
    let reset = two(
        0,
        ChannelVoice::control_change(
            ControllerNumber::RESET_ALL_CONTROLLERS,
            ControlValue::new(0),
        ),
    );
    assert_eq!(chain.render(4), [(2, reset)]);
    assert_eq!(readings.losses(), Losses::lost(1));
}

#[test]
fn a_midi2_packet_passes_to_midi2_as_it_is() {
    let (node, _) = ToMidi2::new(Seconds::new(0.01));
    let mut chain = Chain::new(vec![Box::new(node)], 64);
    chain.send(0, on2(60, 0));
    assert_eq!(chain.render(1), [(0, on2(60, 0))]);
}

#[test]
fn a_midi2_control_change_the_protocol_ignores_is_not_passed_on() {
    let (node, readings) = ToMidi2::new(Seconds::new(0.01));
    let mut chain = Chain::new(vec![Box::new(node)], 64);
    let change = |number| {
        two(
            0,
            ChannelVoice::control_change(
                ControllerNumber::new(number).unwrap(),
                ControlValue::new(1),
            ),
        )
    };
    for (frame, number) in (0..).zip([0, 6, 32, 38, 98, 99, 100, 101, 7]) {
        chain.send(frame, change(number));
    }
    assert_eq!(chain.render(4), [(8, change(7))]);
    assert_eq!(readings.losses(), Losses::ZERO);
}

#[test]
fn a_note_past_the_capacity_of_a_to_midi1_is_counted_as_a_message() {
    let (node, readings) = ToMidi1::new(Translation::Default);
    let mut chain = Chain::new(vec![Box::new(node.with_capacity(1))], 64);
    chain.send(10, on(60, 100));
    chain.send(20, on(64, 100));
    assert_eq!(chain.render(1), [(10, on(60, 100))]);
    assert_eq!(readings.losses().messages, Losses::refused(1));
    assert_eq!(readings.losses().untranslatable, Losses::ZERO);
}
