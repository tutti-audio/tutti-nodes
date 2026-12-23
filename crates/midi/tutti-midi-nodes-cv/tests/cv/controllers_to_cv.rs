//! The signals of `ControllersToCv`, against figures: fractions of full scale, the channel's
//! bend range and the defaults of General MIDI and RP-015.

use crate::support::{BLOCK, assert_stream, sent};
use tutti_events::Timed;
use tutti_midi_nodes_cv::{ControllersToCv, Signal, SignalError};
use tutti_nodes_contract::Instance;
use tutti_nodes_contract::midi::{
    at, bend, control, first, key, midi1, note_off, note_on, outputs, voice,
};
use tutti_ump::midi1::channel_voice;
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_ump::midi1::parameter_number::Rpn;
use tutti_ump::midi1::{MidiChannel, U7};
use tutti_ump::midi2::{
    ChannelVoice, ControlValue, PerNoteManagement, RegisteredPerNoteController,
};
use tutti_ump::reserved::MaybeReserved;
use tutti_ump::{Address, Group, Ump};

fn cc(number: u8) -> Signal {
    Signal::Controller(ControllerNumber::new(number).unwrap())
}

fn play<const N: usize>(
    signals: [Signal; N],
    events: impl IntoIterator<Item = Timed<Ump>>,
    blocks: usize,
) -> Vec<Vec<f64>> {
    let node = ControllersToCv::new(signals).expect("signals a message moves");
    play_node(node, N, events, blocks)
}

fn play_node(
    node: ControllersToCv,
    ports: usize,
    events: impl IntoIterator<Item = Timed<Ump>>,
    blocks: usize,
) -> Vec<Vec<f64>> {
    let instance = Instance::<f64>::new(node).with_events(0, events);
    outputs(instance, ports, BLOCK, blocks)
}

/// `value` of the full 32-bit scale.
fn of_full_scale(value: u32) -> f64 {
    f64::from(value) / f64::from(u32::MAX)
}

/// A 14-bit controller value as a fraction of full scale.
fn of_14_bits(msb: u8, lsb: u8) -> f64 {
    f64::from(u32::from(msb) * 128 + u32::from(lsb)) / 16_383.0
}

/// The value of `steps` (frame, value) pairs at frame `n`, `start` before the first.
fn stepped(steps: &[(usize, f64)], start: f64, n: usize) -> f64 {
    let last = steps.iter().take_while(|&&(at, _)| at <= n).last();
    last.map_or(start, |&(_, value)| value)
}

#[test]
fn a_controller_steps_at_its_frame_to_its_fraction_of_full_scale() {
    let events = [
        sent(10, control(74, 1 << 31)),
        sent(40, control(75, 7)),
        sent(70, control(74, u32::MAX)),
        sent(100, control(74, 0)),
    ];
    let streams = play([cc(74), cc(75)], events, 2);
    let brightness = [(10, of_full_scale(1 << 31)), (70, 1.0), (100, 0.0)];
    assert_stream(
        &streams[0],
        |n| stepped(&brightness, 0.0, n),
        1e-12,
        "CC 74",
    );
    let other = [(40, of_full_scale(7))];
    assert_stream(&streams[1], |n| stepped(&other, 0.0, n), 1e-15, "CC 75");
}

#[test]
fn the_channels_kept_controllers_start_at_their_defaults_and_take_their_lsb() {
    let midi1_cc = |frame, number, value| {
        let message = channel_voice::Message::ControlChange {
            controller: ControllerNumber::new(number).unwrap(),
            value: U7::new(value).unwrap(),
        };
        at(frame, midi1(first(), message))
    };
    let events = [
        midi1_cc(10, 1, 64),
        midi1_cc(20, 33, 1),
        midi1_cc(30, 7, 127),
        midi1_cc(40, 11, 0),
        midi1_cc(50, 10, 127),
        midi1_cc(60, 10, 0),
    ];
    let streams = play([cc(1), cc(7), cc(11), cc(10)], events, 2);
    // M2-115: an MSB alone is scaled to 32 bits, and 64 is the centre. With its LSB it is the
    // 14-bit pair.
    let modulation = [(10, of_full_scale(1 << 31)), (20, of_14_bits(64, 1))];
    assert_stream(&streams[0], |n| stepped(&modulation, 0.0, n), 1e-12, "CC 1");
    // General MIDI starts volume at 100, expression at 127 and pan at the centre.
    let volume = [(30, 1.0)];
    assert_stream(
        &streams[1],
        |n| stepped(&volume, of_14_bits(100, 0), n),
        1e-12,
        "CC 7",
    );
    let expression = [(40, 0.0)];
    let start = of_14_bits(127, 0);
    assert_stream(
        &streams[2],
        |n| stepped(&expression, start, n),
        1e-12,
        "CC 11",
    );
    // RP-036: 127 is hard right and 0 hard left.
    let pan = [(50, 1.0), (60, -1.0)];
    assert_stream(&streams[3], |n| stepped(&pan, 0.0, n), 1e-12, "CC 10");
}

/// M2-104 section 7.4.6: a MIDI 2.0 Control Change has a 32-bit value, and the channel keeps
/// all of it.
#[test]
fn a_full_scale_midi2_controller_reads_exactly_one() {
    let events = [1, 7, 10, 11].map(|number| sent(0, control(number, u32::MAX)));
    let streams = play([cc(1), cc(7), cc(10), cc(11)], events, 1);
    let read: Vec<f64> = streams.iter().map(|stream| stream[0]).collect();
    assert_eq!(read, [1.0; 4]);
}

#[test]
fn the_bend_is_in_octaves_over_the_channels_range_and_pressure_over_full_scale() {
    let range = ChannelVoice::RegisteredController {
        controller: Rpn::PITCH_BEND_SENSITIVITY,
        // RPN 0: semitones in the top 7 bits.
        value: ControlValue::new(12 << 25),
    };
    let events = [
        sent(5, bend(u32::MAX)),
        sent(30, range),
        sent(
            50,
            ChannelVoice::ChannelPressure(ControlValue::new(1 << 30)),
        ),
        sent(90, bend(0)),
    ];
    let streams = play([Signal::PitchBend, Signal::ChannelPressure], events, 2);
    let pitch = [(5, 2.0 / 12.0), (30, 1.0), (90, -1.0)];
    assert_stream(&streams[0], |n| stepped(&pitch, 0.0, n), 1e-12, "bend");
    let pressure = [(50, of_full_scale(1 << 30))];
    assert_stream(
        &streams[1],
        |n| stepped(&pressure, 0.0, n),
        1e-9,
        "pressure",
    );
}

#[test]
fn reset_all_controllers_returns_what_rp_015_names() {
    let events = [
        sent(0, control(1, u32::MAX)),
        sent(0, control(11, 0)),
        sent(0, control(74, u32::MAX)),
        sent(0, control(2, u32::MAX)),
        sent(0, bend(u32::MAX)),
        sent(0, ChannelVoice::ChannelPressure(ControlValue::MAX)),
        sent(40, control(121, 0)),
    ];
    let signals = [
        cc(1),
        cc(11),
        cc(74),
        Signal::PitchBend,
        Signal::ChannelPressure,
    ];
    let streams = play(signals, events, 1);
    // RP-015: modulation, bend and pressure to 0, expression to 127; controller 74 stays.
    let after: Vec<f64> = streams.iter().map(|s| s[40]).collect();
    assert_eq!(after, [0.0, of_14_bits(127, 0), 1.0, 0.0, 0.0]);
    let before: Vec<f64> = streams.iter().map(|s| s[39]).collect();
    assert_eq!(before, [1.0, 0.0, 1.0, 2.0 / 12.0, 1.0]);
    // A controller of its own that RP-015 names goes back too: the damper.
    let events = [sent(0, control(64, u32::MAX)), sent(20, control(121, 0))];
    let streams = play([cc(64)], events, 1);
    assert_stream(
        &streams[0],
        |n| if n < 20 { 1.0 } else { 0.0 },
        0.0,
        "CC 64",
    );
}

#[test]
fn per_note_signals_are_of_the_note_that_plays() {
    let pressure = |note, value| ChannelVoice::PolyPressure {
        note: key(note),
        value: ControlValue::new(value),
    };
    let timbre = |note, value| ChannelVoice::RegisteredPerNoteController {
        note: key(note),
        controller: MaybeReserved::Value(RegisteredPerNoteController::SoundController5),
        value: ControlValue::new(value),
    };
    let own = |note, value| ChannelVoice::AssignablePerNoteController {
        note: key(note),
        controller: 7,
        value: ControlValue::new(value),
    };
    let reset = ChannelVoice::PerNoteManagement {
        note: key(62),
        management: PerNoteManagement::Reset,
    };
    let events = [
        // Told before the note: it has them from its first frame.
        sent(0, timbre(60, 1 << 31)),
        sent(10, note_on(60, 100)),
        sent(20, pressure(60, u32::MAX)),
        sent(25, own(60, 1 << 30)),
        // Another index and another number: neither output's.
        sent(
            27,
            ChannelVoice::AssignablePerNoteController {
                note: key(60),
                controller: 8,
                value: ControlValue::MAX,
            },
        ),
        sent(
            28,
            ChannelVoice::RegisteredPerNoteController {
                note: key(60),
                controller: MaybeReserved::Value(RegisteredPerNoteController::Modulation),
                value: ControlValue::MAX,
            },
        ),
        // Another number's: not this note's.
        sent(30, pressure(62, 1 << 30)),
        sent(40, note_off(60)),
        // The released note still takes its values.
        sent(50, pressure(60, 1 << 29)),
        // The new note has its own, stored above.
        sent(60, note_on(62, 100)),
        sent(70, timbre(62, u32::MAX)),
        sent(80, reset),
    ];
    let signals = [
        Signal::NotePressure,
        Signal::NoteController(RegisteredPerNoteController::SoundController5),
        Signal::NoteAssignable(7),
    ];
    let streams = play(signals, events, 2);
    let pressures = [
        (20, 1.0),
        (50, of_full_scale(1 << 29)),
        (60, of_full_scale(1 << 30)),
        (80, 0.0),
    ];
    assert_stream(
        &streams[0],
        |n| stepped(&pressures, 0.0, n),
        1e-12,
        "pressure",
    );
    let timbres = [
        (10, of_full_scale(1 << 31)),
        (60, 0.0),
        (70, 1.0),
        (80, 0.0),
    ];
    assert_stream(&streams[1], |n| stepped(&timbres, 0.0, n), 1e-12, "timbre");
    let assignable = [(25, of_full_scale(1 << 30)), (60, 0.0)];
    assert_stream(
        &streams[2],
        |n| stepped(&assignable, 0.0, n),
        1e-12,
        "assignable",
    );
}

#[test]
fn a_controller_node_hears_its_group_and_channel_alone() {
    let other = Address::from(MidiChannel::new(1).unwrap());
    let second = Address {
        group: Group::new(1).unwrap(),
        channel: MidiChannel::MIN,
    };
    let events = [
        sent(5, control(74, u32::MAX)),
        at(20, voice(other, control(74, 0))),
        at(30, voice(second, control(74, 1 << 31))),
    ];
    let node = || ControllersToCv::new([cc(74)]).unwrap();
    let one = play_node(node().with_channel(MidiChannel::MIN), 1, events, 1);
    assert_stream(
        &one[0],
        |n| if n < 5 { 0.0 } else { 1.0 },
        0.0,
        "one channel",
    );
    let any = play_node(node(), 1, events, 1);
    assert_stream(
        &any[0],
        |n| if (5..20).contains(&n) { 1.0 } else { 0.0 },
        0.0,
        "any",
    );
    let group = play_node(node().with_group(second.group), 1, events, 1);
    let half = of_full_scale(1 << 31);
    assert_stream(
        &group[0],
        |n| if n < 30 { 0.0 } else { half },
        1e-12,
        "group 2",
    );
}

#[test]
fn a_signal_no_message_moves_is_refused() {
    for number in [0, 6, 32, 38, 98, 101, 120, 123, 127] {
        let number = ControllerNumber::new(number).unwrap();
        let refused = ControllersToCv::new([cc(1), Signal::Controller(number)]).map(|_| ());
        assert_eq!(refused, Err(SignalError::NotAValue(number)));
    }
    let pitch = Signal::NoteController(RegisteredPerNoteController::Pitch7_25);
    assert_eq!(
        ControllersToCv::new([pitch]).map(|_| ()),
        Err(SignalError::Pitch)
    );
    assert!(ControllersToCv::new([cc(5), cc(97), cc(119)]).is_ok());
}
