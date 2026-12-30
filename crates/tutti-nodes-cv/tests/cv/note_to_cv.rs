//! The signals of `NoteToCv`, against figures: notes, frames, octaves and glide times.

use crate::support::{BLOCK, assert_stream, rate, sent};
use tutti_events::Timed;
use tutti_graph_contract::Instance;
use tutti_nodes_contract::midi::{
    control_change, first_address, midi1_ump, midi2_ump, note_number, note_off, note_on, outputs,
    pitch_bend, timed,
};
use tutti_nodes_cv::NoteToCv;
use tutti_ump::midi1::channel_voice;
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_ump::midi1::{MidiChannel, U7, U14};
use tutti_ump::midi2::{BendValue, ChannelVoice};
use tutti_ump::{Address, Group, Ump};

/// The four streams of a node over `blocks` blocks.
struct Cv {
    gate: Vec<f64>,
    trigger: Vec<f64>,
    pitch: Vec<f64>,
    velocity: Vec<f64>,
}

fn play(node: NoteToCv, events: impl IntoIterator<Item = Timed<Ump>>, blocks: usize) -> Cv {
    let instance = Instance::<f64>::new(node).with_events(0, events);
    let [gate, trigger, pitch, velocity] =
        <[Vec<f64>; 4]>::try_from(outputs(instance, 4, BLOCK, blocks)).expect("four outputs");
    Cv {
        gate,
        trigger,
        pitch,
        velocity,
    }
}

fn mono() -> NoteToCv {
    NoteToCv::mono(note_number(69))
}

fn legato() -> NoteToCv {
    NoteToCv::legato(note_number(69))
}

/// The pitch in octaves of the note `semitones` from Note Number 0, above A4.
fn octaves(semitones: f64) -> f64 {
    (semitones - 69.0) / 12.0
}

fn frames_at_one(stream: &[f64]) -> Vec<usize> {
    let ones = stream.iter().enumerate().filter(|&(_, &x)| x != 0.0);
    ones.map(|(frame, &x)| {
        assert_eq!(x, 1.0, "frame {frame}");
        frame
    })
    .collect()
}

const FULL: u16 = u16::MAX;

#[test]
fn a_note_raises_the_gate_at_its_frame_and_its_note_off_drops_it() {
    let cv = play(
        mono(),
        [sent(37, note_on(60, FULL)), sent(201, note_off(60))],
        5,
    );
    assert_stream(
        &cv.gate,
        |n| f64::from(u8::from((37..201).contains(&n))),
        0.0,
        "gate",
    );
    assert_eq!(frames_at_one(&cv.trigger), [37]);
    // The pitch stays where the note was; before it, it is the reference's.
    assert_stream(
        &cv.pitch,
        |n| if n < 37 { 0.0 } else { octaves(60.0) },
        1e-12,
        "pitch",
    );
}

/// Last-note priority (the allocator's rule): the keys go down in an order in which the most
/// recent key that is down is neither the first, the highest nor the lowest.
#[test]
fn every_new_note_of_a_mono_node_attacks_and_a_legato_move_does_not() {
    let phrase = [
        sent(10, note_on(60, FULL)),
        sent(40, note_on(72, FULL)),
        sent(70, note_on(64, FULL)),
        sent(100, note_on(67, FULL)),
        sent(150, note_off(67)),
        sent(200, note_off(64)),
        sent(250, note_off(72)),
        sent(300, note_off(60)),
    ];
    let pitch = |n| match n {
        0..10 => 0.0,
        10..40 => octaves(60.0),
        40..70 => octaves(72.0),
        70..100 => octaves(64.0),
        100..150 => octaves(67.0),
        150..200 => octaves(64.0),
        200..250 => octaves(72.0),
        _ => octaves(60.0),
    };
    let every = vec![10, 40, 70, 100, 150, 200, 250];
    for (node, attacks) in [(mono(), every), (legato(), vec![10])] {
        let cv = play(node, phrase, 6);
        assert_eq!(frames_at_one(&cv.trigger), attacks, "{node:?}");
        assert_stream(
            &cv.gate,
            |n| f64::from(u8::from((10..300).contains(&n))),
            0.0,
            "gate",
        );
        assert_stream(&cv.pitch, pitch, 1e-12, "pitch");
    }
}

#[test]
fn a_note_off_and_a_note_on_at_one_frame_keep_the_gate_and_give_a_trigger() {
    let events = [
        sent(5, note_on(60, FULL)),
        sent(90, note_off(60)),
        sent(90, note_on(62, FULL)),
    ];
    let cv = play(legato(), events, 3);
    assert_eq!(frames_at_one(&cv.trigger), [5, 90]);
    assert_stream(&cv.gate, |n| f64::from(u8::from(n >= 5)), 0.0, "gate");
}

#[test]
fn the_pitch_is_octaves_above_the_reference_note() {
    let events = [
        sent(0, note_on(81, FULL)),
        sent(64, note_on(57, FULL)),
        sent(128, note_on(72, FULL)),
    ];
    let cv = play(mono(), events, 3);
    assert_stream(
        &cv.pitch,
        |n| [1.0, -1.0, 0.25][n / 64],
        1e-12,
        "pitch from A4",
    );
    let cv = play(
        NoteToCv::mono(note_number(60)),
        [sent(0, note_on(72, FULL))],
        1,
    );
    assert_stream(&cv.pitch, |_| 1.0, 1e-12, "pitch from C4");
}

#[test]
fn a_bend_moves_the_pitch_by_the_channels_range_from_its_frame() {
    // A full bend spans 2 semitones until RPN 0 says otherwise.
    let events = [
        sent(3, pitch_bend(u32::MAX)),
        sent(20, note_on(69, FULL)),
        sent(50, pitch_bend(0)),
        sent(80, note_off(69)),
        // The released note still bends.
        sent(100, pitch_bend(0x8000_0000)),
    ];
    let cv = play(mono(), events, 2);
    let want = |n| match n {
        20..50 => 2.0 / 12.0,
        50..100 => -2.0 / 12.0,
        _ => 0.0,
    };
    assert_stream(&cv.pitch, want, 1e-12, "pitch");
}

#[test]
fn a_per_note_pitch_bend_moves_the_playing_note() {
    let per_note = ChannelVoice::PerNotePitchBend {
        note: note_number(69),
        value: BendValue::new(u32::MAX),
    };
    let events = [sent(0, note_on(69, FULL)), sent(30, per_note)];
    let cv = play(mono(), events, 1);
    // The per-note range is 48 semitones; the pitch word rounds to 2^-25 of a semitone.
    assert_stream(&cv.pitch, |n| if n < 30 { 0.0 } else { 4.0 }, 1e-8, "pitch");
}

#[test]
fn a_midi1_registered_parameter_and_data_increment_set_the_bend_range() {
    let cc = |number, value| {
        let message = channel_voice::Message::ControlChange {
            controller: ControllerNumber::new(number).unwrap(),
            value: U7::new(value).unwrap(),
        };
        midi1_ump(first_address(), message)
    };
    let full = midi1_ump(
        first_address(),
        channel_voice::Message::PitchBend(U14::new(0x3FFF).unwrap()),
    );
    let note = channel_voice::Message::note_on(note_number(69), U7::new(127).unwrap());
    let events = [
        timed(0, cc(101, 0)),
        timed(0, cc(100, 0)),
        timed(0, cc(6, 12)),
        timed(0, cc(38, 0)),
        timed(1, midi1_ump(first_address(), note)),
        timed(10, full),
        // One Data Increment of the sensitivity is one cent.
        timed(40, cc(96, 0)),
    ];
    let cv = play(mono(), events, 1);
    let want = |n| match n {
        0..10 => 0.0,
        10..40 => 1.0,
        _ => 12.01 / 12.0,
    };
    assert_stream(&cv.pitch, want, 1e-12, "pitch");
}

/// Portamento On, and a Portamento Time of 8, which is 30 cents a millisecond.
fn portamento() -> [Timed<Ump>; 2] {
    [
        sent(0, control_change(65, u32::MAX)),
        sent(0, control_change(5, 8 << 25)),
    ]
}

/// The pitch of a glide from `from` to `to` (semitones from Note Number 0) that starts at frame
/// `start` and lasts `frames`.
fn glide(n: usize, start: usize, frames: f64, from: f64, to: f64) -> f64 {
    let along = ((n - start) as f64 / frames).min(1.0);
    octaves(from + (to - from) * along)
}

/// An octave at 30 cents a millisecond: 40 ms.
fn octave_frames() -> f64 {
    0.040 * rate()
}

#[test]
fn portamento_glides_from_the_key_before_in_the_time_the_channel_was_told() {
    for (node, attacks) in [(mono(), vec![10, 100]), (legato(), vec![10])] {
        let mut events = portamento().to_vec();
        events.extend([sent(10, note_on(60, FULL)), sent(100, note_on(72, FULL))]);
        let cv = play(node, events, 36);
        let want = |n| match n {
            0..10 => 0.0,
            10..100 => octaves(60.0),
            _ => glide(n, 100, octave_frames(), 60.0, 72.0),
        };
        assert_stream(&cv.pitch, want, 1e-12, "pitch");
        // The arrival is inside the stream.
        assert_eq!(cv.pitch[100 + 1920], octaves(72.0));
        assert_eq!(cv.pitch[100 + 960], octaves(66.0));
        assert_eq!(frames_at_one(&cv.trigger), attacks);
    }
}

#[test]
fn a_portamento_control_glides_one_note_from_its_key_with_the_bend_on_top() {
    let events = [
        sent(0, control_change(5, 8 << 25)),
        sent(0, pitch_bend(u32::MAX)),
        // CC 84: the next note glides from key 48.
        sent(0, control_change(84, 48 << 25)),
        sent(20, note_on(60, FULL)),
        sent(2_000, note_on(72, FULL)),
    ];
    let cv = play(mono(), events, 36);
    let want = |n| match n {
        0..20 => 0.0,
        20..2_000 => glide(n, 20, octave_frames(), 48.0, 60.0) + 2.0 / 12.0,
        _ => octaves(72.0) + 2.0 / 12.0,
    };
    assert_stream(&cv.pitch, want, 1e-12, "pitch");
}

#[test]
fn a_note_without_a_glide_ends_the_glide_before_it() {
    let mut events = portamento().to_vec();
    events.extend([
        sent(10, note_on(60, FULL)),
        sent(20, note_on(72, FULL)),
        sent(100, control_change(65, 0)),
        sent(100, note_on(57, FULL)),
    ]);
    let cv = play(mono(), events, 4);
    assert_stream(&cv.pitch[100..], |_| -1.0, 1e-12, "pitch");
}

#[test]
fn a_node_of_one_channel_hears_no_other() {
    let other = Address::from(MidiChannel::new(1).unwrap());
    let events = [
        sent(5, note_on(60, FULL)),
        timed(50, midi2_ump(other, note_on(72, 100))),
        timed(60, midi2_ump(other, pitch_bend(u32::MAX))),
        timed(70, midi2_ump(other, note_off(72))),
    ];
    let cv = play(mono().with_channel(MidiChannel::MIN), events, 2);
    assert_eq!(frames_at_one(&cv.trigger), [5]);
    assert_stream(&cv.gate, |n| f64::from(u8::from(n >= 5)), 0.0, "gate");
    assert_stream(
        &cv.pitch,
        |n| if n < 5 { 0.0 } else { octaves(60.0) },
        1e-12,
        "pitch",
    );
    assert_stream(
        &cv.velocity,
        |n| f64::from(u8::from(n >= 5)),
        0.0,
        "velocity",
    );
    // Without a filter the last note of any channel takes the voice.
    let cv = play(mono(), events, 2);
    assert_eq!(frames_at_one(&cv.trigger), [5, 50]);
    assert_stream(
        &cv.gate,
        |n| f64::from(u8::from((5..70).contains(&n))),
        0.0,
        "gate",
    );
}

#[test]
fn a_node_hears_its_group_alone() {
    let second = Address {
        group: Group::new(1).unwrap(),
        channel: MidiChannel::MIN,
    };
    let events = [
        sent(5, note_on(60, FULL)),
        timed(40, midi2_ump(second, note_on(72, FULL))),
    ];
    let cv = play(mono().with_group(second.group), events, 1);
    assert_eq!(frames_at_one(&cv.trigger), [40]);
    let cv = play(mono(), events, 1);
    assert_eq!(frames_at_one(&cv.trigger), [5]);
}

#[test]
fn the_velocity_is_the_fraction_of_full_scale_kept_until_the_next_note() {
    // 13107 is a fifth of 65535.
    let events = [
        sent(8, note_on(60, 13_107)),
        sent(20, note_off(60)),
        sent(90, note_on(62, FULL)),
        sent(100, note_off(62)),
    ];
    let cv = play(mono(), events, 3);
    let want = |n| match n {
        0..8 => 0.0,
        8..90 => 0.2,
        _ => 1.0,
    };
    assert_stream(&cv.velocity, want, 1e-12, "velocity");
}

#[test]
fn the_damper_keeps_the_gate_until_it_comes_up_and_all_sound_off_drops_it() {
    let events = [
        sent(0, control_change(64, u32::MAX)),
        sent(10, note_on(60, FULL)),
        sent(20, note_off(60)),
        sent(70, control_change(64, 0)),
        sent(100, note_on(60, FULL)),
        sent(130, control_change(120, 0)),
    ];
    let cv = play(mono(), events, 3);
    let want = |n| f64::from(u8::from((10..70).contains(&n) || (100..130).contains(&n)));
    assert_stream(&cv.gate, want, 0.0, "gate");
}

/// A Portamento Control that names the released key of a monophonic node moves its note to the
/// new one (M1 p.16), with no new trigger, and the gate is up again.
#[test]
fn a_released_note_taken_again_raises_the_gate_with_no_trigger() {
    let events = [
        sent(0, note_on(60, FULL)),
        sent(40, note_off(60)),
        sent(100, control_change(84, 60 << 25)),
        sent(100, note_on(67, FULL)),
    ];
    let signals = play(mono(), events, 2);
    assert_stream(
        &signals.gate,
        |n| f64::from(u8::from(!(40..100).contains(&n))),
        0.0,
        "gate",
    );
    assert_eq!(frames_at_one(&signals.trigger), [0]);
}
