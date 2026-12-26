//! The signals of `PolyToCv`, against figures: which voice plays which note, frames and
//! octaves.

use core::num::NonZeroUsize;

use crate::support::{BLOCK, assert_stream, sent};
use tutti_events::Timed;
use tutti_nodes_contract::Instance;
use tutti_nodes_contract::midi::{
    control_change, note_number, note_off, note_on, outputs, pitch_bend, timed,
};
use tutti_nodes_cv::{MAX_VOICES, PolyToCv, TooManyVoices};
use tutti_ump::midi1::system::{self, RealTime};
use tutti_ump::midi2::{Attribute, ChannelVoice, ControlValue, Pitch};
use tutti_ump::{Group, Message, Ump};
use tutti_voice_allocation::{Order, Steal};

/// The streams of one voice.
struct Cv {
    gate: Vec<f64>,
    pitch: Vec<f64>,
    velocity: Vec<f64>,
    pressure: Vec<f64>,
}

const FULL: u16 = u16::MAX;

fn node(voices: usize) -> PolyToCv {
    PolyToCv::new(NonZeroUsize::new(voices).unwrap(), note_number(69)).expect("at most 16")
}

fn play<const N: usize>(
    node: PolyToCv,
    events: impl IntoIterator<Item = Timed<Ump>>,
    blocks: usize,
) -> [Cv; N] {
    let instance = Instance::<f64>::new(node).with_events(0, events);
    let mut streams = outputs(instance, 4 * N, BLOCK, blocks).into_iter();
    core::array::from_fn(|_| {
        let mut next = || streams.next().expect("four outputs a voice");
        Cv {
            gate: next(),
            pitch: next(),
            velocity: next(),
            pressure: next(),
        }
    })
}

/// The pitch in octaves of `key`, above A4.
fn octaves(key: u8) -> f64 {
    (f64::from(key) - 69.0) / 12.0
}

/// 1 in the frames from the first to before the second of each pair of `on`, else 0.
fn gate(on: &[(usize, usize)]) -> impl Fn(usize) -> f64 {
    move |n| {
        f64::from(u8::from(
            on.iter().any(|&(from, to)| (from..to).contains(&n)),
        ))
    }
}

/// `value` from the frame of each step on, 0 before the first.
fn steps(steps: &[(usize, f64)]) -> impl Fn(usize) -> f64 {
    move |n| {
        let passed = steps.iter().rev().find(|&&(at, _)| at <= n);
        passed.map_or(0.0, |&(_, value)| value)
    }
}

fn pressure(key: u8, value: u32) -> ChannelVoice {
    ChannelVoice::PolyPressure {
        note: note_number(key),
        value: ControlValue::new(value),
    }
}

fn real_time(frame: u64, message: RealTime) -> Timed<Ump> {
    let message = system::Message::RealTime(message);
    timed(frame, Message::System(Group::MIN, message).into())
}

#[test]
fn a_node_has_at_most_sixteen_voices() {
    assert_eq!(MAX_VOICES, 16);
    let _ = node(16);
    let too_many = PolyToCv::new(NonZeroUsize::new(17).unwrap(), note_number(69));
    assert_eq!(too_many.unwrap_err(), TooManyVoices(17));
}

#[test]
fn each_note_takes_a_voice_and_its_signals_follow_it_alone() {
    let events = [
        sent(10, note_on(57, FULL)),
        sent(70, note_on(69, FULL / 2)),
        sent(100, note_on(81, FULL)),
        sent(200, note_off(69)),
    ];
    let [a, b, c] = play::<3>(node(3), events, 5);
    for (voice, key, from, to) in [(&a, 57, 10, 320), (&b, 69, 70, 200), (&c, 81, 100, 320)] {
        assert_stream(&voice.gate, gate(&[(from, to)]), 0.0, "gate");
        assert_stream(&voice.pitch, steps(&[(from, octaves(key))]), 1e-12, "pitch");
    }
    let half = f64::from(FULL / 2) / f64::from(FULL);
    assert_stream(&a.velocity, steps(&[(10, 1.0)]), 1e-12, "velocity");
    assert_stream(&b.velocity, steps(&[(70, half)]), 1e-4, "velocity");
}

/// Polyphonic Pressure reaches the voice of its key and no other, and a voice's next note
/// starts at 0.
#[test]
fn pressure_is_the_notes_own() {
    let events = [
        sent(0, note_on(60, FULL)),
        sent(0, note_on(64, FULL)),
        sent(50, pressure(64, u32::MAX)),
        sent(90, pressure(60, u32::MAX / 4)),
        sent(100, ChannelVoice::ChannelPressure(ControlValue::MAX)),
        sent(130, note_off(64)),
        sent(200, note_on(65, FULL)),
    ];
    let [a, b, c] = play::<3>(node(3), events, 4);
    assert_stream(&a.pressure, steps(&[(90, 0.25)]), 1e-6, "first");
    assert_stream(&b.pressure, steps(&[(50, 1.0)]), 1e-6, "second");
    assert_stream(&c.pressure, |_| 0.0, 0.0, "a new note");
    let again = [
        sent(0, note_on(60, FULL)),
        sent(20, pressure(60, u32::MAX)),
        sent(40, note_off(60)),
        sent(100, note_on(62, FULL)),
    ];
    let [a] = play::<1>(node(1), again, 3);
    assert_stream(&a.pressure, steps(&[(20, 1.0), (100, 0.0)]), 1e-6, "reused");
}

/// The oldest voice gives way, and its gate is 0 for the one frame of the new note.
#[test]
fn a_stolen_voice_drops_its_gate_for_the_frame_of_the_new_note() {
    for at in [100, 127, 128] {
        let events = [
            sent(0, note_on(60, FULL)),
            sent(10, note_on(64, FULL)),
            sent(at, note_on(67, FULL)),
        ];
        let [a, b] = play::<2>(node(2), events, 4);
        let at = at as usize;
        assert_stream(&a.gate, gate(&[(0, at), (at + 1, 256)]), 0.0, "stolen");
        assert_stream(
            &a.pitch,
            steps(&[(0, octaves(60)), (at, octaves(67))]),
            1e-12,
            "pitch",
        );
        assert_stream(&b.gate, gate(&[(10, 256)]), 0.0, "kept");
    }
}

/// A voice that never played is taken before a released one, and among released voices the one
/// released longest ago, whatever the order their notes began.
#[test]
fn a_new_note_takes_the_voice_that_has_been_free_longest() {
    let events = [
        sent(0, note_on(60, FULL)),
        sent(10, note_off(60)),
        sent(20, note_on(62, FULL)),
    ];
    let [a, b] = play::<2>(node(2), events, 1);
    assert_stream(&a.gate, gate(&[(0, 10)]), 0.0, "released");
    assert_stream(&b.gate, gate(&[(20, 64)]), 0.0, "never played");

    let events = [
        sent(0, note_on(60, FULL)),
        sent(0, note_on(62, FULL)),
        // The later note ends first.
        sent(20, note_off(62)),
        sent(30, note_off(60)),
        sent(50, note_on(64, FULL)),
    ];
    let [a, b] = play::<2>(node(2), events, 2);
    assert_stream(&a.gate, gate(&[(0, 30)]), 0.0, "released last");
    assert_stream(&b.gate, gate(&[(0, 20), (50, 128)]), 0.0, "released first");
}

/// A voice whose note ended at the very first frame is still taken after one that never
/// played, and under [`Steal::Never`], which frees a released voice, the one free longest is
/// taken first.
#[test]
fn free_voices_are_taken_in_the_order_they_became_free() {
    let events = [
        sent(0, note_on(60, FULL)),
        sent(0, note_off(60)),
        sent(20, note_on(62, FULL)),
    ];
    let [a, b] = play::<2>(node(2), events, 1);
    assert_stream(&a.pitch, |_| octaves(60), 1e-12, "released at frame 0");
    assert_stream(&b.gate, gate(&[(20, 64)]), 0.0, "never played");

    let events = [
        sent(0, note_on(60, FULL)),
        sent(0, note_on(62, FULL)),
        sent(20, note_off(62)),
        sent(30, note_off(60)),
        sent(50, note_on(64, FULL)),
    ];
    let [a, b] = play::<2>(node(2).with_steal(Steal::Never), events, 2);
    assert_stream(&a.gate, gate(&[(0, 30)]), 0.0, "freed last");
    assert_stream(&b.gate, gate(&[(0, 20), (50, 128)]), 0.0, "freed first");
}

#[test]
fn a_node_that_never_steals_drops_the_note() {
    let events = [
        sent(0, note_on(60, FULL)),
        sent(10, note_on(64, FULL)),
        sent(20, note_off(60)),
        sent(30, note_on(67, FULL)),
    ];
    let [a] = play::<1>(node(1).with_steal(Steal::Never), events, 1);
    assert_stream(&a.gate, gate(&[(0, 20), (30, 64)]), 0.0, "gate");
    assert_stream(
        &a.pitch,
        steps(&[(0, octaves(60)), (30, octaves(67))]),
        1e-12,
        "pitch",
    );
}

/// The damper keeps the gate of a key let go, and All Sound Off drops every gate at once.
#[test]
fn the_damper_and_all_sound_off_reach_every_voice() {
    let events = [
        sent(0, note_on(60, FULL)),
        sent(0, note_on(64, FULL)),
        sent(10, control_change(64, u32::MAX)),
        sent(20, note_off(60)),
        sent(40, control_change(120, 0)),
        sent(60, note_on(67, FULL)),
        sent(60, note_on(71, FULL)),
    ];
    let [a, b] = play::<2>(node(2), events, 2);
    assert_stream(&a.gate, gate(&[(0, 40), (60, 128)]), 0.0, "first");
    assert_stream(&b.gate, gate(&[(0, 40), (60, 128)]), 0.0, "second");
}

#[test]
fn a_bend_moves_every_voice_of_its_channel() {
    let events = [
        sent(0, note_on(57, FULL)),
        sent(0, note_on(69, FULL)),
        sent(33, pitch_bend(u32::MAX)),
    ];
    let [a, b] = play::<2>(node(2), events, 1);
    for (voice, key) in [(a, 57), (b, 69)] {
        let bent = octaves(key) + 2.0 / 12.0;
        assert_stream(
            &voice.pitch,
            steps(&[(0, octaves(key)), (33, bent)]),
            1e-6,
            "bend",
        );
    }
}

/// Portamento Control moves the voice at its source key with no new attack, the other voices
/// staying where they are.
#[test]
fn a_portamento_control_glides_one_voice_with_no_new_attack() {
    let events = [
        sent(0, control_change(5, 8 << 25)),
        sent(0, note_on(57, FULL)),
        sent(0, note_on(64, FULL)),
        sent(100, control_change(84, 57 << 25)),
        sent(100, note_on(69, FULL)),
    ];
    let [a, b] = play::<2>(node(2), events, 100);
    assert_stream(&a.gate, gate(&[(0, 6_400)]), 0.0, "no new attack");
    assert_eq!(a.pitch[100], octaves(57));
    assert!(a.pitch[101] > octaves(57) && a.pitch[101] < octaves(69));
    assert_eq!(a.pitch[6_399], octaves(69));
    assert_stream(&b.pitch, |_| octaves(64), 1e-12, "the other voice");
}

/// An Active Sensing timeout drops every gate, and System Reset leaves every output zero.
#[test]
fn system_messages_reach_every_voice() {
    let events = [
        real_time(1, RealTime::ActiveSensing),
        sent(2, note_on(60, FULL)),
        sent(3, note_on(64, FULL)),
    ];
    // 330 ms at 48 kHz is 15840 frames: the first frame past that from frame 3 is 15844.
    let voices = play::<2>(node(2), events, 260);
    for (voice, from) in voices.iter().zip([2, 3]) {
        assert_stream(&voice.gate, gate(&[(from, 15_844)]), 0.0, "timeout");
    }

    let events = [
        sent(0, note_on(60, FULL)),
        sent(0, note_on(64, FULL)),
        sent(5, pressure(60, u32::MAX)),
        real_time(100, RealTime::Reset),
    ];
    let voices = play::<2>(node(2), events, 3);
    for voice in &voices {
        for stream in [&voice.gate, &voice.pitch, &voice.velocity, &voice.pressure] {
            assert!(stream[100..].iter().all(|&x| x == 0.0));
        }
    }
}

/// A Portamento Control that names a released key moves its voice to the new one (M1 p.16), and
/// the voice leaves its release: its gate is up again. Under [`Steal::Never`], which frees a
/// released voice, the new note starts that voice anew instead, to the same signals.
#[test]
fn a_released_voice_taken_again_raises_its_gate() {
    for steal in [
        Steal::Never,
        Steal::By(Order::Oldest),
        Steal::By(Order::Quietest),
    ] {
        let events = [
            sent(0, note_on(60, FULL)),
            sent(40, note_off(60)),
            sent(100, control_change(84, 60 << 25)),
            sent(100, note_on(67, FULL)),
        ];
        let [voice] = play::<1>(node(1).with_steal(steal), events, 40);
        let frames = voice.gate.len();
        assert_stream(&voice.gate, gate(&[(0, 40), (100, frames)]), 0.0, "gate");
        assert!(
            (voice.pitch[frames - 1] - octaves(67)).abs() < 1e-12,
            "{steal:?}"
        );
    }
}

/// A glide starts at the pitch of its source key, also for a note that carries a pitch of its own
/// (M2-104 section 7.4.3, Pitch 7.9).
#[test]
fn a_glide_to_a_told_pitch_starts_at_its_source() {
    let told_note = ChannelVoice::NoteOn {
        note: note_number(69),
        velocity: tutti_ump::midi2::Velocity::MAX,
        attribute: Attribute::Pitch7_9(Pitch::from(note_number(72))),
    };
    let events = [
        sent(0, control_change(5, u32::MAX)),
        sent(0, control_change(84, 57 << 25)),
        sent(0, told_note),
    ];
    let [voice] = play::<1>(node(1), events, 1);
    assert!(
        (voice.pitch[0] - octaves(57)).abs() < 1e-9,
        "{}",
        voice.pitch[0]
    );
}
