//! The first voice: its pitch, its envelope, its filter, and the instrument that plays it.

use std::f64::consts::PI;

use crate::support::{SHAPE, frequency, off, on, rules, sent, streams};
use tutti_graph_contract::Instance;
use tutti_nodes_contract::midi::{note_number, pitch_bend};
use tutti_nodes_instrument::{
    DAMP_TIME, Instrument, InstrumentVoice, MelodicPatch, Modulation, SynthControls, SynthVoice,
};
use tutti_ump::midi1::MidiChannel;
use tutti_ump::midi2::{ControlValue, Velocity};
use tutti_units::{Hz, Normalized, Seconds, Semitones};
use tutti_voice_allocation::{
    Glide, NoteControl, NoteStart, NoteVoice, Patch, VoicePitch, VoiceSpec,
};

const RATE: f64 = 48_000.0;

/// A voice whose filter passes the fundamental of `key` and little else.
fn voice(cutoff: f64) -> (SynthVoice, SynthControls) {
    let (mut voice, controls) = SynthVoice::new();
    controls.cutoff.store(Hz::new(cutoff));
    controls.attack.store(Seconds::new(0.0));
    controls.sustain.store(Normalized::MAX);
    voice.prepare(tutti_units::SampleRate::HZ_48000);
    (voice, controls)
}

fn note(key: u8, velocity: Velocity, glide: Option<Glide>) -> NoteStart {
    NoteStart {
        channel: MidiChannel::MIN,
        key: note_number(key),
        tune: Semitones::new(0.0),
        own_pitch: None,
        pressure: ControlValue::MIN,
        velocity,
        spec: VoiceSpec {
            group: None,
            scope: 0,
            tag: 0,
        },
        glide,
    }
}

fn rendered(voice: &mut SynthVoice, bend: f64, frames: usize) -> Vec<f64> {
    let mut out = vec![0.0_f64; frames];
    let modulation = Modulation {
        bend: Semitones::new(bend),
        ..Modulation::default()
    };
    voice.render_mono(&modulation, &mut out);
    out
}

/// The frequency of equal temperament with key 69 at 440 Hz.
fn equal(key: f64) -> f64 {
    440.0 * ((key - 69.0) / 12.0).exp2()
}

/// The frequency a second of the note `start` settles at, after half a second.
fn pitch_of(start: &NoteStart, bend: f64, then: impl FnOnce(&mut SynthVoice)) -> f64 {
    let (mut voice, _) = voice(equal(f64::from(start.key.get())));
    voice.start(start, &());
    then(&mut voice);
    frequency(&rendered(&mut voice, bend, 72_000)[24_000..])
}

#[test]
fn a_note_sounds_at_its_keys_frequency_moved_by_tuning_bend_and_per_note_pitch() {
    let a4 = note(69, Velocity::MAX, None);
    let close = |got: f64, want: f64| assert!((got - want).abs() < 0.05, "got {got}, want {want}");
    close(pitch_of(&a4, 0.0, |_| {}), 440.0);
    close(pitch_of(&note(45, Velocity::MAX, None), 0.0, |_| {}), 110.0);
    close(pitch_of(&a4, 2.0, |_| {}), equal(71.0));
    close(
        pitch_of(&a4, 0.0, |v| v.tune(Semitones::new(0.5))),
        equal(69.5),
    );
    let at = |number: f64| NoteControl::Pitch {
        key: Semitones::new(number),
        per_note_bend: Semitones::new(0.0),
    };
    let told = |v: &mut SynthVoice| v.control(at(76.0));
    close(pitch_of(&a4, 0.0, told), equal(76.0));
    // A note that loses its own pitch is told its key's.
    let cleared = at(69.0);
    let reset = |v: &mut SynthVoice| {
        told(v);
        v.control(cleared);
    };
    close(pitch_of(&a4, 0.0, reset), 440.0);
}

/// A glide moves in a straight line of semitones over its time and then stays.
#[test]
fn a_glide_moves_from_its_key_to_the_notes_in_its_time() {
    let glide = Glide {
        from: note_number(57),
        from_tune: Semitones::new(0.0),
        time: Seconds::new(2.0),
    };
    let (mut voice, _) = voice(440.0);
    voice.start(&note(69, Velocity::MAX, Some(glide)), &());
    let out = rendered(&mut voice, 0.0, 144_000);
    // Around 1 s, half way: key 63. The window is 0.1 s, in which the glide moves 0.6 semitones.
    let middle = frequency(&out[45_600..50_400]);
    assert!((middle / equal(63.0) - 1.0).abs() < 0.005, "{middle}");
    let after = frequency(&out[100_000..]);
    assert!((after - 440.0).abs() < 0.05, "{after}");
}

/// The level is the envelope times the square of the velocity: a fall across the whole scale
/// takes the release time, from the frame of the release, and the voice is then at rest.
#[test]
fn a_release_falls_in_a_straight_line_to_rest_and_velocity_is_squared() {
    let (mut held, controls) = voice(20_000.0);
    controls.release.store(Seconds::new(0.01));
    held.start(&note(69, Velocity::MAX, None), &());
    let held = rendered(&mut held, 0.0, 2_000);
    for velocity in [Velocity::MAX, Velocity::CENTER] {
        let (mut released, controls) = voice(20_000.0);
        controls.release.store(Seconds::new(0.01));
        released.start(&note(69, velocity, None), &());
        let mut out = rendered(&mut released, 0.0, 1_000);
        released.release(Velocity::CENTER);
        assert!(!released.is_at_rest());
        out.extend(rendered(&mut released, 0.0, 1_000));
        let gain = (f64::from(velocity.get()) / 65_535.0).powi(2);
        for (n, (&got, &full)) in out.iter().zip(&held).enumerate() {
            let along = n.saturating_sub(1_000) as f64 / 480.0;
            let want = full * gain * (1.0 - along).max(0.0);
            assert!((got - want).abs() < 1e-9, "frame {n}: {got}, want {want}");
        }
        assert!(released.is_at_rest());
    }
}

#[test]
fn a_damped_voice_is_at_rest_within_the_damp_time() {
    let (mut voice, controls) = voice(2_000.0);
    controls.release.store(Seconds::new(5.0));
    voice.start(&note(69, Velocity::MAX, None), &());
    let _ = rendered(&mut voice, 0.0, 100);
    voice.damp();
    let frames = (DAMP_TIME.get() * RATE).round() as usize;
    let _ = rendered(&mut voice, 0.0, frames / 2);
    assert!(!voice.is_at_rest());
    let _ = rendered(&mut voice, 0.0, frames / 2 + 1);
    assert!(voice.is_at_rest());
}

/// GM2 section 3.3.7: a releasing note above its sustain level that the damper catches decays to
/// that level and holds, past the end of the release it was in.
#[test]
fn a_recaptured_voice_holds_at_its_sustain() {
    let (mut voice, controls) = voice(2_000.0);
    controls.sustain.store(Normalized::new(0.25).unwrap());
    controls.decay.store(Seconds::new(0.05));
    controls.release.store(Seconds::new(0.1));
    voice.start(&note(69, Velocity::MAX, None), &());
    let _ = rendered(&mut voice, 0.0, 10);
    voice.release(Velocity::CENTER);
    let _ = rendered(&mut voice, 0.0, 480);
    assert!(voice.level().get() > 0.25, "still above the sustain");
    voice.recapture();
    let _ = rendered(&mut voice, 0.0, 48_000);
    let level = voice.level().get();
    assert!((level - 0.25).abs() < 1e-9, "the sustain: {level}");
    voice.release(Velocity::CENTER);
    let _ = rendered(&mut voice, 0.0, 4_801);
    assert!(voice.is_at_rest(), "a caught note is released again");
}

/// A damped note is ending, not released by its key: the damper does not take it back.
#[test]
fn a_damped_voice_is_not_recaptured() {
    let (mut voice, controls) = voice(2_000.0);
    controls.sustain.store(Normalized::new(0.25).unwrap());
    voice.start(&note(69, Velocity::MAX, None), &());
    let _ = rendered(&mut voice, 0.0, 10);
    voice.damp();
    voice.recapture();
    let frames = (DAMP_TIME.get() * RATE).round() as usize;
    let _ = rendered(&mut voice, 0.0, frames + 1);
    assert!(voice.is_at_rest());
}

/// A voice moved to another key while releasing attacks again from where it is.
#[test]
fn a_retargeted_voice_leaves_its_release() {
    let (mut voice, controls) = voice(440.0);
    controls.release.store(Seconds::new(0.1));
    voice.start(&note(69, Velocity::MAX, None), &());
    let _ = rendered(&mut voice, 0.0, 100);
    voice.release(Velocity::CENTER);
    let _ = rendered(&mut voice, 0.0, 100);
    voice.retarget(
        VoicePitch::new(note_number(69), Semitones::new(0.0)),
        Velocity::CENTER,
        ControlValue::MIN,
        None,
    );
    let _ = rendered(&mut voice, 0.0, 9_600);
    assert!(!voice.is_at_rest());
    let level = voice.level().get();
    assert!(
        (level - 1.0).abs() < 1e-9,
        "the sustain, at the struck velocity: {level}"
    );
}

/// The amplitude of the `hz` component of `stream`, which holds a whole number of its cycles.
pub(crate) fn component(stream: &[f64], hz: f64) -> f64 {
    let (re, im) = stream
        .iter()
        .enumerate()
        .fold((0.0, 0.0), |(re, im), (n, &x)| {
            let angle = 2.0 * PI * hz * n as f64 / RATE;
            (re + x * angle.cos(), im + x * angle.sin())
        });
    2.0 * f64::hypot(re, im) / stream.len() as f64
}

/// The filter is the two-pole low-pass at the cutoff and Q of its cells: by the bilinear
/// transform, `|H| = 1 / sqrt((1 - w^2)^2 + (w / q)^2)` with `w = tan(pi f / fs) / tan(pi fc / fs)`.
#[test]
fn the_filter_attenuates_as_a_two_pole_low_pass_at_its_cutoff() {
    let level = |cutoff: f64| {
        let (mut voice, _) = voice(cutoff);
        voice.start(&note(81, Velocity::MAX, None), &());
        component(&rendered(&mut voice, 0.0, 96_000)[48_000..], 880.0)
    };
    let response = |cutoff: f64| {
        let w = (PI * 880.0 / RATE).tan() / (PI * cutoff / RATE).tan();
        let q = std::f64::consts::FRAC_1_SQRT_2;
        1.0 / f64::hypot(1.0 - w * w, w / q)
    };
    let got = level(220.0) / level(3_520.0);
    let want = response(220.0) / response(3_520.0);
    assert!((got / want - 1.0).abs() < 1e-3, "got {got}, want {want}");
}

/// Through the instrument: a note starts at exactly the frame of its event, the same sound
/// whatever the frame, and a bend moves it.
#[test]
fn an_instrument_starts_the_synth_voice_at_its_events_frame() {
    let play = |at: u64| {
        let (node, _) = Instrument::new(rules(4), MelodicPatch, SynthVoice::new().0);
        let [left, _] = streams::<f64>(Instance::new(node).with_events(0, [on(at, 69)]), 12);
        left
    };
    let (first, later) = (play(0), play(333));
    assert!(first[1..4].iter().all(|&x| x != 0.0), "{:?}", &first[..4]);
    assert!(later[..333].iter().all(|&x| x == 0.0));
    assert_eq!(later[333..], first[..first.len() - 333]);
}

#[test]
fn a_melodic_patch_plays_no_note_of_a_rhythm_channel() {
    let strike = |role| {
        let mut voices = 0;
        MelodicPatch.voices(
            tutti_voice_allocation::Strike {
                channel: MidiChannel::MIN,
                key: note_number(60),
                velocity: Velocity::MAX,
                program: tutti_voice_allocation::Program {
                    bank: tutti_voice_allocation::Bank {
                        msb: tutti_ump::midi1::U7::MIN,
                        lsb: tutti_ump::midi1::U7::MIN,
                    },
                    number: tutti_ump::midi1::U7::MIN,
                },
                role,
            },
            &mut |_| voices += 1,
        );
        voices
    };
    assert_eq!(strike(tutti_voice_allocation::Role::Melody), 1);
    assert_eq!(strike(tutti_voice_allocation::Role::Rhythm), 0);
}

/// A released note of the synth voice falls silent and the instrument then sleeps, keeping the
/// bits it would give awake.
#[test]
fn an_instrument_of_synth_voices_sleeps_after_the_release() {
    use tutti_graph_contract::{InputBlock, Source, idle_is_honest};
    let script = vec![InputBlock::new(64, Source::Silence, Source::Silence); 60];
    let make = || {
        let (voice, controls) = SynthVoice::new();
        controls.release.store(Seconds::new(0.01));
        let (node, _) = Instrument::new(rules(4), MelodicPatch, voice);
        Instance::<f64>::new(node)
            .with_events(0, [on(3, 69), sent(200, pitch_bend(0)), off(640, 69)])
            .with_quiet_event_outputs()
    };
    let summary = idle_is_honest(make, SHAPE, Default::default(), &script).unwrap();
    // At the Note Off the decay has reached 0.917, so the release takes 441 frames, into block
    // 16: block 17 is the first silent one and reports, and blocks 18 to 59 are skipped.
    assert_eq!(summary.skipped, 42, "{summary:?}");
}

/// A voice used again, as a stolen one is, gives the bits of a new one.
#[test]
fn a_started_voice_keeps_nothing_of_the_note_before() {
    let start = note(69, Velocity::MAX, None);
    let (mut fresh, _) = voice(1_000.0);
    fresh.start(&start, &());
    let (mut used, _) = voice(1_000.0);
    used.start(&note(50, Velocity::CENTER, None), &());
    used.control(NoteControl::Pitch {
        key: Semitones::new(80.0),
        per_note_bend: Semitones::new(0.0),
    });
    let _ = rendered(&mut used, 1.0, 1_001);
    used.start(&start, &());
    assert_eq!(
        rendered(&mut used, 0.0, 500),
        rendered(&mut fresh, 0.0, 500)
    );
}

/// The gain of the two-pole low-pass at `cutoff` and the resting Q, at `hz`.
fn low_pass(cutoff: f64, hz: f64) -> f64 {
    let w = (PI * hz / RATE).tan() / (PI * cutoff / RATE).tan();
    1.0 / f64::hypot(1.0 - w * w, w / std::f64::consts::FRAC_1_SQRT_2)
}

/// A cutoff written while a note sounds moves that note, over `GAIN_RAMP` and not at once.
#[test]
fn a_cutoff_written_under_a_note_moves_it_over_the_ramp() {
    let play = |write: Option<f64>| {
        let (mut voice, controls) = voice(3_520.0);
        voice.start(&note(81, Velocity::MAX, None), &());
        let mut out = rendered(&mut voice, 0.0, 48_000);
        if let Some(cutoff) = write {
            controls.cutoff.store(Hz::new(cutoff));
        }
        out.extend(rendered(&mut voice, 0.0, 96_000));
        out
    };
    let (unmoved, moved) = (play(None), play(Some(220.0)));
    assert_eq!(moved[..48_000], unmoved[..48_000]);
    // The first of 240 steps has moved the filter by a 240th of the way.
    let first = (moved[48_000] - unmoved[48_000]).abs();
    assert!(first < 0.02, "a jump of {first}");
    let got = component(&moved[96_000..], 880.0) / component(&unmoved[96_000..], 880.0);
    let want = low_pass(220.0, 880.0) / low_pass(3_520.0, 880.0);
    assert!((got / want - 1.0).abs() < 1e-3, "got {got}, want {want}");
}

/// A resonance written while a note sounds moves it: at the cutoff the gain is the Q.
#[test]
fn a_resonance_written_under_a_note_moves_it() {
    let (mut voice, controls) = voice(880.0);
    voice.start(&note(81, Velocity::MAX, None), &());
    let before = rendered(&mut voice, 0.0, 96_000);
    controls.resonance.store(tutti_units::Q::clamped(4.0));
    let after = rendered(&mut voice, 0.0, 96_000);
    let got = component(&after[48_000..], 880.0) / component(&before[48_000..], 880.0);
    let want = 4.0 / std::f64::consts::FRAC_1_SQRT_2;
    assert!((got / want - 1.0).abs() < 1e-3, "got {got}, want {want}");
}

/// The level of a voice `frames` after `write` is made to the cells of a note that has sounded
/// for `before` frames, the note released first if `released`.
fn level_after(
    set: impl Fn(&SynthControls),
    before: usize,
    released: bool,
    write: impl Fn(&SynthControls),
    frames: usize,
) -> f64 {
    let (mut voice, controls) = voice(2_000.0);
    set(&controls);
    voice.start(&note(69, Velocity::MAX, None), &());
    let _ = rendered(&mut voice, 0.0, before);
    if released {
        voice.release(Velocity::CENTER);
    }
    write(&controls);
    let _ = rendered(&mut voice, 0.0, frames);
    voice.level().get()
}

#[test]
fn a_sustain_written_under_a_note_is_reached() {
    let level = level_after(
        |_| {},
        100,
        false,
        |c| c.sustain.store(Normalized::new(0.25).unwrap()),
        4_800,
    );
    assert!((level - 0.25).abs() < 1e-9, "{level}");
}

/// A release shortened while a note releases ends it in the new time.
#[test]
fn a_release_written_under_a_releasing_note_changes_its_fall() {
    let slow = |c: &SynthControls| c.release.store(Seconds::new(1.0));
    let unmoved = level_after(slow, 100, true, |_| {}, 960);
    assert!(unmoved > 0.9, "{unmoved}");
    let shortened = level_after(
        slow,
        100,
        true,
        |c| c.release.store(Seconds::new(0.01)),
        960,
    );
    assert_eq!(shortened, 0.0);
}

/// An attack shortened while a note attacks reaches the top sooner.
#[test]
fn an_attack_written_under_an_attacking_note_changes_its_rise() {
    let slow = |c: &SynthControls| c.attack.store(Seconds::new(1.0));
    let unmoved = level_after(slow, 480, false, |_| {}, 480);
    assert!(unmoved < 0.03, "{unmoved}");
    let shortened = level_after(
        slow,
        480,
        false,
        |c| c.attack.store(Seconds::new(0.005)),
        480,
    );
    assert!((shortened - 1.0).abs() < 1e-9, "{shortened}");
}

/// A decay shortened while a note decays reaches the sustain sooner.
#[test]
fn a_decay_written_under_a_decaying_note_changes_its_fall() {
    let slow = |c: &SynthControls| {
        c.decay.store(Seconds::new(10.0));
        c.sustain.store(Normalized::new(0.5).unwrap());
    };
    let unmoved = level_after(slow, 480, false, |_| {}, 480);
    assert!(unmoved > 0.99, "{unmoved}");
    let shortened = level_after(slow, 480, false, |c| c.decay.store(Seconds::new(0.01)), 480);
    assert!((shortened - 0.5).abs() < 1e-9, "{shortened}");
}

/// A damped note stays within the damp time whatever is written after.
#[test]
fn a_write_after_damping_does_not_slow_the_note() {
    let (mut voice, controls) = voice(2_000.0);
    voice.start(&note(69, Velocity::MAX, None), &());
    let _ = rendered(&mut voice, 0.0, 100);
    voice.damp();
    controls.release.store(Seconds::new(5.0));
    let _ = rendered(
        &mut voice,
        0.0,
        (DAMP_TIME.get() * RATE).round() as usize + 1,
    );
    assert!(voice.is_at_rest());
}

/// A note started after a write has what was written from its first frame.
#[test]
fn a_new_note_takes_the_cells_at_once() {
    let start = note(69, Velocity::MAX, None);
    let (mut fresh, _) = voice(220.0);
    fresh.start(&start, &());
    let (mut used, controls) = voice(3_520.0);
    used.start(&start, &());
    let _ = rendered(&mut used, 0.0, 100);
    controls.cutoff.store(Hz::new(220.0));
    used.start(&start, &());
    assert_eq!(
        rendered(&mut used, 0.0, 500),
        rendered(&mut fresh, 0.0, 500)
    );
}

/// A glide starts at the pitch of its source key, also for a note that has a pitch of its own,
/// which its start or its move says.
#[test]
fn a_glide_to_a_told_pitch_starts_at_its_source() {
    let glide = Glide {
        from: note_number(57),
        from_tune: Semitones::new(0.0),
        time: Seconds::new(2.0),
    };
    let told = Some(Semitones::new(72.0));
    // The first 0.1 s, in which the glide goes 0.75 of its 15 semitones, half at the middle.
    let from_the_source = |voice: &mut SynthVoice| {
        let heard = frequency(&rendered(voice, 0.0, 4_800));
        assert!((heard / equal(57.375) - 1.0).abs() < 0.01, "{heard}");
    };
    let (mut started, _) = voice(2_000.0);
    let mut start = note(69, Velocity::MAX, Some(glide));
    start.own_pitch = told;
    started.start(&start, &());
    from_the_source(&mut started);

    let (mut moved, _) = voice(2_000.0);
    moved.start(&note(69, Velocity::MAX, None), &());
    let _ = rendered(&mut moved, 0.0, 480);
    moved.retarget(
        VoicePitch::new(note_number(69), Semitones::new(0.0)).with_own_pitch(told),
        Velocity::MAX,
        ControlValue::MIN,
        Some(glide),
    );
    from_the_source(&mut moved);
}
