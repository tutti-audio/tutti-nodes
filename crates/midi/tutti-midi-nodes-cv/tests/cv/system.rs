//! The system messages both nodes read: Universal System Exclusive, Active Sensing and System
//! Reset, against the figures of their specifications.

use crate::support::{BLOCK, assert_stream, sent};
use tutti_events::Timed;
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_midi_nodes_cv::{ControllersToCv, NoteToCv, Signal};
use tutti_nodes_contract::midi::{
    EVENTS_ONLY, control_change, note_number, note_off, note_on, outputs, pitch_bend, timed,
};
use tutti_nodes_contract::{Instance, Source, render, script};
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_ump::midi1::system::{self, RealTime};
use tutti_ump::midi2::{ChannelVoice, ControlValue};
use tutti_ump::{Group, Message, Ump, sysex7};
use tutti_units::SampleRate;
use tutti_voice_allocation::DeviceId;

const FULL: u16 = u16::MAX;

/// The gate, trigger, pitch and velocity of a node over `frames` frames at least.
fn notes(
    node: NoteToCv,
    events: impl IntoIterator<Item = Timed<Ump>>,
    frames: usize,
) -> [Vec<f64>; 4] {
    let instance = Instance::<f64>::new(node).with_events(0, events);
    <[Vec<f64>; 4]>::try_from(outputs(instance, 4, BLOCK, frames.div_ceil(BLOCK)))
        .expect("four outputs")
}

fn controllers(
    signals: &[Signal],
    events: impl IntoIterator<Item = Timed<Ump>>,
    frames: usize,
) -> Vec<Vec<f64>> {
    let node = ControllersToCv::new(signals.iter().copied()).expect("signals a message moves");
    let instance = Instance::<f64>::new(node).with_events(0, events);
    outputs(instance, signals.len(), BLOCK, frames.div_ceil(BLOCK))
}

fn mono() -> NoteToCv {
    NoteToCv::mono(note_number(69))
}

/// The pitch in octaves of the note `semitones` from Note Number 0, above A4.
fn octaves(semitones: f64) -> f64 {
    (semitones - 69.0) / 12.0
}

/// 1 in the frames from the first to before the second of each pair of `on`, else 0.
fn gate(on: &[(usize, usize)]) -> impl Fn(usize) -> f64 {
    move |n| {
        f64::from(u8::from(
            on.iter().any(|&(from, to)| (from..to).contains(&n)),
        ))
    }
}

/// The SysEx7 packets of `bytes` (`F0` to `F7`), all at `frame`.
fn sysex(frame: u64, bytes: &[u8]) -> Vec<Timed<Ump>> {
    let message = sysex7::Message::try_from(bytes).expect("a System Exclusive message");
    let packets = message.packets(Group::MIN);
    packets.map(|packet| timed(frame, packet)).collect()
}

/// Master Coarse Tuning to all devices (CA-025): `semitones` from A440.
fn coarse_tuning(frame: u64, semitones: i8) -> Vec<Timed<Ump>> {
    let msb = 0x40_u8.wrapping_add_signed(semitones);
    sysex(frame, &[0xF0, 0x7F, 0x7F, 0x04, 0x04, 0x00, msb, 0xF7])
}

/// Master Fine Tuning to all devices (CA-025): the 14-bit `value`, `0x2000` for none.
fn fine_tuning(frame: u64, value: u16) -> Vec<Timed<Ump>> {
    let [lsb, msb] = [(value & 0x7F) as u8, (value >> 7) as u8];
    sysex(frame, &[0xF0, 0x7F, 0x7F, 0x04, 0x03, lsb, msb, 0xF7])
}

/// A real-time Single Note Tuning Change of tuning program 0: `key` to `semitone` and
/// `fraction` / 16384 of the next.
fn retune_key(frame: u64, key: u8, semitone: u8, fraction: u16) -> Vec<Timed<Ump>> {
    let [msb, lsb] = [(fraction >> 7) as u8, (fraction & 0x7F) as u8];
    let bytes = [
        0xF0, 0x7F, 0x7F, 0x08, 0x02, 0x00, 0x01, key, semitone, msb, lsb, 0xF7,
    ];
    sysex(frame, &bytes)
}

/// General MIDI System On (`01`), System Off (`02`) or Level 2 System On (`03`).
fn general_midi(frame: u64, which: u8) -> Vec<Timed<Ump>> {
    sysex(frame, &[0xF0, 0x7E, 0x7F, 0x09, which, 0xF7])
}

fn real_time(frame: u64, group: Group, message: RealTime) -> Timed<Ump> {
    let message = system::Message::RealTime(message);
    timed(frame, Message::System(group, message).into())
}

fn active_sensing(frame: u64) -> Timed<Ump> {
    real_time(frame, Group::MIN, RealTime::ActiveSensing)
}

fn joined<const N: usize>(parts: [Vec<Timed<Ump>>; N]) -> Vec<Timed<Ump>> {
    parts.into_iter().flatten().collect()
}

/// CA-025 (GM2 sections 4.2 and 4.3): Master Coarse Tuning is in semitones and Master Fine
/// Tuning in 8192nds of 100 cents, and both move the pitch.
#[test]
fn master_coarse_and_fine_tuning_shift_the_pitch() {
    let events = joined([
        vec![sent(0, note_on(69, FULL))],
        coarse_tuning(10, 2),
        // 4096 above the centre: 50 cents.
        fine_tuning(20, 0x3000),
        // The least value: 100 cents down.
        fine_tuning(30, 0),
        vec![sent(40, pitch_bend(u32::MAX))],
    ]);
    let want = |n| match n {
        0..10 => 0.0,
        10..20 => 2.0 / 12.0,
        20..30 => 2.5 / 12.0,
        30..40 => 1.0 / 12.0,
        _ => 3.0 / 12.0,
    };
    let [_, _, pitch, _] = notes(mono(), events.clone(), 64);
    assert_stream(&pitch, want, 1e-12, "pitch");
    let bend = controllers(&[Signal::PitchBend], events, 64);
    assert_stream(&bend[0], want, 1e-12, "bend");
}

/// M1 p.40: a device answers to its own ID and to All Call, and to no other.
#[test]
fn a_universal_message_to_another_device_is_not_read() {
    let coarse = |frame, device, semitones: u8| {
        let bytes = [0xF0, 0x7F, device, 0x04, 0x04, 0x00, semitones, 0xF7];
        sysex(frame, &bytes)
    };
    let events = joined([
        vec![sent(0, note_on(69, FULL))],
        coarse(10, 0x23, 0x42),
        coarse(20, 0x22, 0x41),
    ]);
    let device = DeviceId::new(0x22).unwrap();
    let [_, _, pitch, _] = notes(mono().with_device(device), events.clone(), 64);
    let want = |n| if n < 20 { 0.0 } else { 1.0 / 12.0 };
    assert_stream(&pitch, want, 1e-12, "pitch");
    let node = ControllersToCv::new([Signal::PitchBend]).unwrap();
    let instance = Instance::<f64>::new(node.with_device(device)).with_events(0, events);
    let bend = outputs(instance, 1, BLOCK, 1);
    assert_stream(&bend[0], want, 1e-12, "bend");
}

/// MIDI Tuning, Single Note Tuning Change (Real-Time): a sounding note is re-tuned at once
/// while it sounds, and a later note takes its key's tuning.
#[test]
fn a_single_note_tuning_change_moves_that_note() {
    let events = joined([
        vec![sent(0, note_on(60, FULL))],
        // Another key's: the note stays.
        retune_key(10, 62, 70, 0),
        retune_key(20, 60, 61, 0x2000),
        vec![sent(40, note_off(60)), sent(50, note_on(62, FULL))],
    ]);
    let [gate_out, trigger, pitch, _] = notes(mono(), events, 64);
    let want = |n| match n {
        0..20 => octaves(60.0),
        20..50 => octaves(61.5),
        _ => octaves(70.0),
    };
    assert_stream(&pitch, want, 1e-12, "pitch");
    assert_stream(&gate_out, gate(&[(0, 40), (50, 64)]), 0.0, "gate");
    // The change strikes nothing.
    assert_eq!(trigger.iter().sum::<f64>(), 2.0);
}

/// M1 p.52 and GM2 sections 4.9.1 to 4.9.3: the sounding note is muted, and the bend, the
/// Master Tuning and the key's tuning are back at their initial state.
#[test]
fn general_midi_system_messages_return_the_tuning_to_its_initial_state() {
    for which in [0x01, 0x02, 0x03] {
        let events = joined([
            vec![sent(0, pitch_bend(u32::MAX))],
            coarse_tuning(0, 2),
            vec![sent(10, note_on(60, FULL))],
            retune_key(20, 60, 61, 0x2000),
            general_midi(100, which),
            vec![sent(200, note_on(62, FULL))],
        ]);
        let [gate_out, _, pitch, velocity] = notes(mono(), events, 256);
        let want = |n| match n {
            0..10 => 0.0,
            10..20 => octaves(64.0),
            20..100 => octaves(65.5),
            100..200 => octaves(60.0),
            _ => octaves(62.0),
        };
        assert_stream(&pitch, want, 1e-12, "pitch");
        assert_stream(&gate_out, gate(&[(10, 100), (200, 256)]), 0.0, "gate");
        assert_stream(&velocity, gate(&[(10, 256)]), 0.0, "velocity");
    }
}

/// GM2 sections 2.5 and 4.9.1: System On leaves every channel polyphonic, so one voice goes to
/// the latest note and none is returned to; System Off brings the node's own mode back.
#[test]
fn a_legato_node_is_polyphonic_from_general_midi_system_on_to_system_off() {
    let events = joined([
        general_midi(0, 0x03),
        vec![
            sent(10, note_on(60, FULL)),
            sent(100, note_on(64, FULL)),
            sent(200, note_off(64)),
        ],
        general_midi(300, 0x02),
        vec![
            sent(310, note_on(60, FULL)),
            sent(400, note_on(64, FULL)),
            sent(500, note_off(64)),
        ],
    ]);
    let [gate_out, trigger, pitch, _] = notes(NoteToCv::legato(note_number(69)), events, 576);
    assert_stream(&gate_out, gate(&[(10, 200), (310, 576)]), 0.0, "gate");
    let attacks: Vec<usize> = (0..trigger.len()).filter(|&n| trigger[n] != 0.0).collect();
    assert_eq!(attacks, [10, 100, 310]);
    assert_eq!(pitch[550], octaves(60.0));
}

/// Every message that returns a device to its initial state returns every signal to where a
/// new node has it: General MIDI's System messages (GM2 section 4.9) and System Reset (M1
/// p.33).
#[test]
fn a_system_message_or_system_reset_returns_the_controllers_to_their_initial_values() {
    let controller = |number| Signal::Controller(ControllerNumber::new(number).unwrap());
    let signals = [
        controller(1),
        controller(7),
        controller(11),
        controller(10),
        controller(74),
        Signal::PitchBend,
        Signal::ChannelPressure,
        Signal::NotePressure,
    ];
    // General MIDI starts volume at 100 and expression at 127, as 14-bit pairs.
    let initial = [
        0.0,
        12_800.0 / 16_383.0,
        16_256.0 / 16_383.0,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
    ];
    let moved = [1.0, 0.0, 0.0, 1.0, 1.0, 4.0 / 12.0, 1.0, 1.0];
    let messages = [
        general_midi(100, 0x01),
        general_midi(100, 0x02),
        general_midi(100, 0x03),
        vec![real_time(100, Group::MIN, RealTime::Reset)],
    ];
    for message in messages {
        let events = joined([
            vec![
                sent(0, control_change(1, u32::MAX)),
                sent(0, control_change(7, 0)),
                sent(0, control_change(11, 0)),
                sent(0, control_change(10, u32::MAX)),
                sent(0, control_change(74, u32::MAX)),
                sent(0, pitch_bend(u32::MAX)),
                sent(0, ChannelVoice::ChannelPressure(ControlValue::MAX)),
            ],
            coarse_tuning(0, 2),
            vec![
                sent(10, note_on(60, FULL)),
                sent(
                    20,
                    ChannelVoice::PolyPressure {
                        note: note_number(60),
                        value: ControlValue::MAX,
                    },
                ),
            ],
            message,
        ]);
        let streams = controllers(&signals, events, 128);
        let before: Vec<f64> = streams.iter().map(|stream| stream[99]).collect();
        assert_eq!(before, moved);
        let after: Vec<f64> = streams.iter().map(|stream| stream[100]).collect();
        assert_eq!(after, initial);
    }
}

/// M1 p.33: System Reset turns voices off and returns the device to its power-up condition.
#[test]
fn system_reset_returns_a_note_node_to_its_power_up_condition() {
    let events = joined([
        coarse_tuning(0, 2),
        retune_key(0, 69, 70, 0),
        vec![
            sent(0, pitch_bend(u32::MAX)),
            sent(10, note_on(69, FULL)),
            real_time(100, Group::MIN, RealTime::Reset),
            sent(200, note_on(69, FULL)),
        ],
    ]);
    let [gate_out, _, pitch, velocity] = notes(mono(), events, 256);
    assert_stream(&gate_out, gate(&[(10, 100), (200, 256)]), 0.0, "gate");
    assert_stream(&velocity, gate(&[(10, 100), (200, 256)]), 0.0, "velocity");
    let want = |n| match n {
        10..100 => 5.0 / 12.0,
        _ => 0.0,
    };
    assert_stream(&pitch[10..], |n| want(n + 10), 1e-12, "pitch");
}

// M1 p.32: after an Active Sensing, a receiver that gets no message turns off all voices. It
// judges at over 330 ms: at 48 kHz, the first frame more than 330 ms after the last message is
// 15 841 frames on.

#[test]
fn an_active_sensing_timeout_drops_the_gate_at_its_frame() {
    let second = Group::new(1).unwrap();
    let events = [
        active_sensing(0),
        sent(480, note_on(60, FULL)),
        // Another Group's message is not this input's.
        real_time(9_600, second, RealTime::TimingClock),
        sent(17_000, note_on(64, FULL)),
    ];
    let [gate_out, ..] = notes(mono(), events, 40_000);
    // The note after the timeout stays: nothing is expected until another Active Sensing.
    assert_stream(
        &gate_out,
        gate(&[(480, 16_321), (17_000, 40_000)]),
        0.0,
        "gate",
    );
}

/// The time is that of the output frames at the graph's rate: at 44.1 kHz, 330 ms is 14 553
/// frames.
#[test]
fn the_active_sensing_time_is_counted_in_frames_at_the_graphs_rate() {
    let config = RenderConfig::new(
        SampleRate::new(44_100.0).unwrap(),
        RenderConfig::DEFAULT_MAX_BLOCK,
        RenderMode::Offline,
    );
    // Frame 441 is 10 ms.
    let events = [active_sensing(0), sent(441, note_on(60, FULL))];
    let instance = Instance::<f64>::new(mono()).with_events(0, events);
    let steps = script(256, BLOCK, Source::Silence, Source::Silence);
    let blocks = render(instance, EVENTS_ONLY, config, &steps);
    let gate_out: Vec<f64> = blocks
        .iter()
        .flat_map(|planes| planes[..BLOCK].iter().copied())
        .collect();
    assert_stream(&gate_out, gate(&[(441, 14_995)]), 0.0, "gate");
}

#[test]
fn any_message_of_the_group_restarts_the_active_sensing_time() {
    let events = [
        active_sensing(0),
        sent(480, note_on(60, FULL)),
        real_time(9_600, Group::MIN, RealTime::TimingClock),
    ];
    let [gate_out, ..] = notes(
        mono().with_channel(tutti_ump::midi1::MidiChannel::MIN),
        events,
        26_000,
    );
    assert_stream(&gate_out, gate(&[(480, 25_441)]), 0.0, "gate");
}

#[test]
fn without_active_sensing_silence_turns_nothing_off() {
    let [gate_out, ..] = notes(mono(), [sent(480, note_on(60, FULL))], 40_000);
    assert_stream(&gate_out, gate(&[(480, 40_000)]), 0.0, "gate");
}

#[test]
fn an_active_sensing_timeout_lifts_the_damper() {
    let events = [
        active_sensing(0),
        sent(10, control_change(64, u32::MAX)),
        sent(480, note_on(60, FULL)),
        sent(960, note_off(60)),
    ];
    let [gate_out, ..] = notes(mono(), events, 20_000);
    assert_stream(&gate_out, gate(&[(480, 16_801)]), 0.0, "gate");
}

/// M1 p.32: the keys that were down are forgotten with their voices, so none is returned to.
#[test]
fn an_active_sensing_timeout_leaves_a_controller_node_no_key_to_return_to() {
    let pressure = ChannelVoice::PolyPressure {
        note: note_number(60),
        value: ControlValue::MAX,
    };
    let phrase = [
        sent(48, note_on(60, FULL)),
        sent(96, note_on(64, FULL)),
        sent(17_000, note_off(64)),
        sent(17_010, pressure),
    ];
    let signals = [Signal::NotePressure];
    let sensed = std::iter::once(active_sensing(0)).chain(phrase);
    let streams = controllers(&signals, sensed, 17_100);
    assert_stream(&streams[0], |_| 0.0, 0.0, "after the timeout");
    let streams = controllers(&signals, phrase, 17_100);
    assert_eq!(streams[0][17_010], 1.0, "without Active Sensing 60 returns");
}
