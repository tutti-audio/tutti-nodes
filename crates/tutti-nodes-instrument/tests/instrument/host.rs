//! What the instrument node does with its events: frames, levels, voices and system messages.

use std::f64::consts::{FRAC_PI_2, FRAC_PI_4};

use crate::support::{
    BLOCK, Level, One, assert_stream, control, instrument, off, on, real_time, rules, sent,
    streams, sysex,
};
use tutti_events::Timed;
use tutti_nodes_contract::midi::{midi2_ump, pitch_bend, timed};
use tutti_nodes_contract::{Instance, Source, Step, render};
use tutti_nodes_instrument::{CUT_FADE, GAIN_RAMP, Instrument, SynthVoice};
use tutti_ump::midi1::MidiChannel;
use tutti_ump::midi1::system::RealTime;
use tutti_ump::{Address, Group, Ump};
use tutti_voice_allocation::{Order, Steal};

/// The pan position of CC 10 value `value`, as a quarter turn (RP-036: values 0 and 1 are hard
/// left, 64 the centre, 127 hard right).
fn angle(value: u8) -> f64 {
    FRAC_PI_2 * f64::from(value.saturating_sub(1)) / 126.0
}

/// The gain of a channel at its initial Volume of 100 and Expression of 127 (GM2 sections
/// 3.3.4 and 3.3.6): each proportional to the square of its value, read on 14 bits with an LSB
/// of 0 out of 16383.
fn initial() -> f64 {
    (100.0 * 128.0 / 16383.0 * (127.0 * 128.0 / 16383.0_f64)).powi(2)
}

/// What each side of a centred channel at its initial levels gives for `keys`.
fn centred(keys: &[u8]) -> f64 {
    let sum: f64 = keys.iter().map(|&key| f64::from(key) / 1000.0).sum();
    sum * initial() * FRAC_PI_4.cos()
}

fn played(events: impl IntoIterator<Item = Timed<Ump>>, blocks: usize) -> [Vec<f64>; 2] {
    streams::<f64>(Instance::new(instrument(8)).with_events(0, events), blocks)
}

/// A note sounds from exactly the frame of its Note On to the frame before its Note Off, at any
/// position in a block.
#[test]
fn a_note_starts_and_stops_at_the_frames_of_its_events() {
    let [left, right] = played([on(100, 60), off(333, 60)], 8);
    let want = |n| {
        if (100..333).contains(&n) {
            centred(&[60])
        } else {
            0.0
        }
    };
    assert_stream(&left, want, 1e-6, "left");
    assert_stream(&right, want, 1e-6, "right");
}

/// GM2 sections 3.3.4 to 3.3.6 and RP-036: Volume and Expression are each proportional to the
/// square of the value, and Pan is constant power with 64 the centre.
#[test]
fn volume_expression_and_pan_give_their_stated_gains() {
    for (volume, expression, pan) in [
        (127, 127, 64),
        (64, 127, 64),
        (127, 32, 64),
        (100, 127, 1),
        (100, 127, 127),
        (90, 70, 96),
    ] {
        let events = [
            control(0, 7, volume),
            control(0, 11, expression),
            control(0, 10, pan),
            on(0, 60),
        ];
        let [left, right] = played(events, 2);
        let position = f64::from(volume) / 127.0 * f64::from(expression) / 127.0;
        let gain = 0.060 * position * position;
        let what = format!("volume {volume}, expression {expression}, pan {pan}");
        // The MIDI 1.0 values are scaled to 32 bits (M2-115), so a middle value is not quite
        // its fraction of 127.
        assert_stream(&left, |_| gain * angle(pan).cos(), 2e-4, &what);
        assert_stream(&right, |_| gain * angle(pan).sin(), 2e-4, &what);
    }
}

/// GM2 section 4.1: Master Volume is proportional to the square of its 14-bit value.
#[test]
fn master_volume_is_the_square_of_its_value() {
    let mut events = vec![on(0, 60)];
    // Half way, 0x2000 of 0x3FFF, at frame 640.
    events.extend(sysex(
        640,
        &[0xF0, 0x7F, 0x7F, 0x04, 0x01, 0x00, 0x40, 0xF7],
    ));
    let [left, _] = played(events, 20);
    let half = (f64::from(0x2000) / f64::from(0x3FFF)).powi(2);
    assert_stream(&left[..640], |_| centred(&[60]), 1e-9, "before");
    assert_stream(&left[900..], |_| centred(&[60]) * half, 1e-9, "after");
}

/// A change on a sounding channel moves in a straight line over [`GAIN_RAMP`] from its frame;
/// one made with the note is there at once.
#[test]
fn a_sounding_channel_reaches_a_new_volume_over_the_gain_ramp() {
    let ramp = (GAIN_RAMP.get() * 48_000.0) as usize;
    assert_eq!(ramp, 240);
    let [left, _] = played([on(0, 60), control(100, 7, 0)], 8);
    let want = |n: usize| {
        let along = (n + 1).saturating_sub(100).min(ramp) as f64 / ramp as f64;
        centred(&[60]) * (1.0 - along)
    };
    assert_stream(&left, want, 1e-9, "ramp");

    let [left, _] = played([control(100, 7, 0), on(100, 60)], 4);
    assert_stream(&left, |_| 0.0, 0.0, "a note on a channel already at 0");
}

/// A channel's gains are its own: a note on another channel keeps its level, and each is at its
/// own.
#[test]
fn each_channel_has_its_own_level() {
    let other = Address {
        group: Group::MIN,
        channel: MidiChannel::new(1).unwrap(),
    };
    let events = [
        control(0, 7, 0),
        on(0, 60),
        timed(
            0,
            midi2_ump(other, tutti_nodes_contract::midi::note_on(70, u16::MAX)),
        ),
    ];
    let [left, _] = played(events, 2);
    assert_stream(&left, |_| centred(&[70]), 1e-9, "the other channel alone");
}

/// A bend moves the note from its frame.
#[test]
fn a_bend_reaches_the_voices_of_its_channel_at_its_frame() {
    let [left, _] = played([on(0, 60), sent(70, pitch_bend(u32::MAX))], 2);
    let want = |n| {
        let bend = if n < 70 { 0.0 } else { 2.0 };
        (60.0 + bend) / 1000.0 * initial() * FRAC_PI_4.cos()
    };
    assert_stream(&left, want, 1e-6, "bend");
}

/// The part a note stolen at frame `at` still gives at frame `n`: a straight fall over
/// [`CUT_FADE`] frames.
fn fading(n: usize, at: usize) -> f64 {
    let length = CUT_FADE.get();
    match n.checked_sub(at) {
        Some(along) if along < length => (length - along) as f64 / length as f64,
        _ => 0.0,
    }
}

/// The largest difference between two frames that follow each other.
fn largest_step(stream: &[f64]) -> f64 {
    stream
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f64::max)
}

fn mono_voice(events: impl IntoIterator<Item = Timed<Ump>>, blocks: usize) -> [Vec<f64>; 2] {
    let node = instrument(1);
    streams::<f64>(Instance::new(node).with_events(0, events), blocks)
}

/// The note that takes a voice starts at its event's frame, and the note it took falls to
/// silence beside it over [`CUT_FADE`] frames.
#[test]
fn a_stolen_note_fades_out_beside_the_note_that_took_its_voice() {
    assert_eq!(CUT_FADE.get(), 256);
    let [left, right] = mono_voice([on(0, 100), on(100, 64)], 8);
    let want = |n: usize| {
        if n < 100 {
            centred(&[100])
        } else {
            centred(&[64]) + centred(&[100]) * fading(n, 100)
        }
    };
    assert_stream(&left, want, 1e-9, "left");
    assert_stream(&right, want, 1e-9, "right");

    // Key 0 is silent in this voice, so what is left is the stolen note alone: no frame of it
    // is further from the one before than a 256th of the note's level.
    let [left, _] = mono_voice([on(0, 100), on(100, 0)], 8);
    let bound = centred(&[100]) / 256.0 + 1e-12;
    let step = largest_step(&left[1..]);
    assert!(step <= bound, "a step of {step} over {bound}");
    assert_eq!(left[356..], [0.0; 156]);
}

/// Fades that overlap are summed: a voice taken again within [`CUT_FADE`] frames cuts no
/// note that is fading.
#[test]
fn a_voice_taken_again_within_a_fade_keeps_both_fades() {
    let [left, _] = mono_voice([on(0, 100), on(20, 90), on(40, 0)], 8);
    let want = |n: usize| match n {
        0..20 => centred(&[100]),
        20..40 => centred(&[90]) + centred(&[100]) * fading(n, 20),
        _ => centred(&[100]) * fading(n, 20) + centred(&[90]) * fading(n, 40),
    };
    assert_stream(&left, want, 1e-9, "two fades");
}

/// A voice taken at the frame it was started has given nothing, so nothing of that note fades:
/// the fade heard is the one of the note before it.
#[test]
fn a_voice_taken_before_it_gave_a_frame_leaves_no_fade() {
    let [left, _] = mono_voice([on(0, 50), on(10, 100), on(10, 0)], 8);
    let want = |n: usize| match n {
        0..10 => centred(&[50]),
        _ => centred(&[50]) * fading(n, 10),
    };
    assert_stream(&left, want, 1e-9, "the first note's fade alone");
}

/// A System Reset silences a fading note with the rest.
#[test]
fn system_reset_silences_a_fading_note() {
    let [left, _] = mono_voice([on(0, 100), on(20, 0), real_time(30, RealTime::Reset)], 6);
    assert!(left[29] > 0.0);
    assert_eq!(left[30..], [0.0; 6 * BLOCK - 30]);
}

/// The synth voice stolen at the peak of its wave steps no further than its two notes' waves
/// and the fall of the fade do.
#[test]
fn a_stolen_synth_note_does_not_step() {
    let play = |events: Vec<Timed<Ump>>| {
        let (voice, controls) = SynthVoice::new();
        controls.cutoff.store(tutti_units::Hz::new(300.0));
        let (node, _) = Instrument::new(rules(1), One, voice);
        let [left, _] = streams::<f64>(Instance::new(node).with_events(0, events), 40);
        left
    };
    let alone = play(vec![on(0, 45)]);
    let peak = (1_200..1_800)
        .max_by(|&a, &b| alone[a].abs().total_cmp(&alone[b].abs()))
        .unwrap();
    let new = play(vec![on(peak as u64, 33)]);
    let stolen = play(vec![on(0, 45), on(peak as u64, 33)]);
    let level = alone[peak].abs();
    let bound = largest_step(&alone) + largest_step(&new) + level / 256.0;
    assert!(
        level > 4.0 * bound,
        "the cut would be heard: {level} {bound}"
    );
    let step = largest_step(&stolen);
    assert!(step <= bound, "a step of {step} over {bound}");
}

/// GM2 section 3.5.1 and MIDI 1.0: All Sound Off mutes a channel's notes, a held one too,
/// within [`CUT_FADE`] frames of its own, with no step; so does a GM2 System On (section 4.9.1).
#[test]
fn all_sound_off_and_system_on_fade_a_note_out_over_the_cut_fade() {
    let system_on = |frame| sysex(frame, &[0xF0, 0x7E, 0x7F, 0x09, 0x03, 0xF7]);
    for (what, cut) in [
        ("All Sound Off", vec![control(100, 120, 0)]),
        ("GM2 System On", system_on(100)),
    ] {
        let mut events = vec![control(0, 64, 127), on(0, 100), off(50, 100)];
        events.extend(cut);
        let [left, right] = played(events, 8);
        let want = |n: usize| match n {
            0..100 => centred(&[100]),
            _ => centred(&[100]) * fading(n, 100),
        };
        assert_stream(&left, want, 1e-9, what);
        assert_stream(&right, want, 1e-9, what);
        assert_eq!(left[100 + CUT_FADE.get()..], [0.0; 156], "{what}");
    }
}

/// GM2 section 2.8.1: a Closed Hi-Hat mutes the sounding Open Hi-Hat of its Rhythm Channel at
/// once, which falls over [`CUT_FADE`] frames beside the new note.
#[test]
fn an_exclusive_group_fades_the_muted_note_out_over_the_cut_fade() {
    let drums = Address {
        group: Group::MIN,
        channel: MidiChannel::new(9).unwrap(),
    };
    let hit = |frame, key| {
        let message = tutti_nodes_contract::midi::note_on(key, 0x8000);
        timed(frame, midi2_ump(drums, message))
    };
    let play = |hits: Vec<Timed<Ump>>| {
        // GM2 System On makes Channel 10 a Rhythm Channel.
        let mut events = sysex(0, &[0xF0, 0x7E, 0x7F, 0x09, 0x03, 0xF7]);
        events.extend(hits);
        played(events, 8)[0].clone()
    };
    let open = play(vec![hit(0, 46)])[0];
    let closed = play(vec![hit(0, 42)])[0];
    assert!(open > 0.0 && closed > 0.0);
    let both = play(vec![hit(0, 46), hit(100, 42)]);
    let want = |n: usize| match n {
        0..100 => open,
        _ => closed + open * fading(n, 100),
    };
    assert_stream(&both, want, 1e-9, "hi-hats");
}

/// The synth voice cut by All Sound Off at the peak of its wave steps no further than its wave
/// and the fall of the fade do, and is silent after [`CUT_FADE`] frames.
#[test]
fn all_sound_off_does_not_step_a_synth_note() {
    let play = |events: Vec<Timed<Ump>>| {
        let (voice, controls) = SynthVoice::new();
        controls.cutoff.store(tutti_units::Hz::new(300.0));
        let (node, _) = Instrument::new(rules(1), One, voice);
        let [left, _] = streams::<f64>(Instance::new(node).with_events(0, events), 40);
        left
    };
    let alone = play(vec![on(0, 45)]);
    let peak = (1_200..1_800)
        .max_by(|&a, &b| alone[a].abs().total_cmp(&alone[b].abs()))
        .unwrap();
    let cut = play(vec![on(0, 45), control(peak as u64, 120, 0)]);
    let level = alone[peak].abs();
    let bound = largest_step(&alone) + level / 256.0;
    assert!(
        level > 4.0 * bound,
        "the cut would be heard: {level} {bound}"
    );
    let step = largest_step(&cut);
    assert!(step <= bound, "a step of {step} over {bound}");
    let end = peak + CUT_FADE.get();
    assert!(cut[end..].iter().all(|&y| y == 0.0));
    assert!(cut[peak..end].iter().any(|&y| y != 0.0), "it fades");
}

/// The allocator's polyphony and steal rule hold: the oldest gives way, or with
/// [`Steal::Never`] the new note is dropped.
#[test]
fn polyphony_and_stealing_follow_the_allocator() {
    let events = [on(0, 60), on(10, 62), on(20, 64)];
    let oldest = Instrument::new(rules(2), One, Level::default()).0;
    let [left, _] = streams::<f64>(Instance::new(oldest).with_events(0, events), 1);
    let want = |n| match n {
        0..10 => centred(&[60]),
        10..20 => centred(&[60, 62]),
        _ => centred(&[62, 64]) + centred(&[60]) * fading(n, 20),
    };
    assert_stream(&left, want, 1e-9, "oldest");

    let never = Instrument::new(rules(2).with_steal(Steal::Never), One, Level::default()).0;
    let [left, _] = streams::<f64>(Instance::new(never).with_events(0, events), 1);
    let want = |n| {
        if n < 10 {
            centred(&[60])
        } else {
            centred(&[60, 62])
        }
    };
    assert_stream(&left, want, 1e-9, "never");

    let newest = Instrument::new(
        rules(2).with_steal(Steal::By(Order::Newest)),
        One,
        Level::default(),
    )
    .0;
    let [left, _] = streams::<f64>(Instance::new(newest).with_events(0, events), 1);
    let want = |n| match n {
        0..10 => centred(&[60]),
        10..20 => centred(&[60, 62]),
        _ => centred(&[60, 64]) + centred(&[62]) * fading(n, 20),
    };
    assert_stream(&left, want, 1e-9, "newest");
}

/// MIDI 1.0 p.32: after an Active Sensing, more than 330 ms with no message releases every
/// voice and lifts the damper, at the first frame past that time, wherever the block is.
#[test]
fn an_active_sensing_timeout_releases_at_its_frame() {
    // 330 ms at 48 kHz is 15840 frames, so the first frame more than 330 ms after the last
    // message, at frame 3, is 15841 frames on.
    let events = [
        real_time(1, RealTime::ActiveSensing),
        on(2, 60),
        control(3, 64, 127),
    ];
    let [left, _] = played(events, 260);
    let timeout = 3 + 15_841;
    let want = |n| {
        if (2..timeout).contains(&n) {
            centred(&[60])
        } else {
            0.0
        }
    };
    assert_stream(&left, want, 1e-9, "timeout");

    let [left, _] = played([on(2, 60)], 260);
    assert_stream(
        &left[2..],
        |_| centred(&[60]),
        1e-9,
        "without Active Sensing",
    );
}

/// MIDI 1.0 p.33 and GM2 section 4.9: System Reset silences every voice at its frame and returns
/// the levels to their initial values, and a GM System On mutes without a click, over
/// [`CUT_FADE`] frames from its own.
#[test]
fn system_reset_and_general_midi_system_on_silence_the_voices() {
    let mut events = vec![control(0, 7, 127), on(0, 60)];
    events.push(real_time(70, RealTime::Reset));
    events.push(on(100, 62));
    events.extend(sysex(130, &[0xF0, 0x7E, 0x7F, 0x09, 0x03, 0xF7]));
    let [left, _] = played(events, 3);
    // Volume 127 is the whole scale; Expression stays at its initial 127 with an LSB of 0.
    let full = 60.0 / 1000.0 * (127.0 * 128.0 / 16383.0_f64).powi(2) * FRAC_PI_4.cos();
    let want = |n| match n {
        0..70 => full,
        100.. => {
            let kept = if n < 130 { 1.0 } else { fading(n, 130) };
            centred(&[62]) * kept
        }
        _ => 0.0,
    };
    assert_stream(&left, want, 1e-6, "reset");
}

#[test]
fn an_instrument_hears_its_group_and_channel_alone() {
    let at = |group: u8, channel: u8, key| {
        let address = Address {
            group: Group::new(group).unwrap(),
            channel: MidiChannel::new(channel).unwrap(),
        };
        timed(
            0,
            midi2_ump(address, tutti_nodes_contract::midi::note_on(key, u16::MAX)),
        )
    };
    let events = [at(0, 2, 60), at(1, 0, 61), at(1, 2, 62)];
    let node = instrument(8)
        .with_group(Group::new(1).unwrap())
        .with_channel(MidiChannel::new(2).unwrap());
    let [left, _] = streams::<f64>(Instance::new(node).with_events(0, events), 1);
    assert_stream(&left, |_| centred(&[62]), 1e-9, "Group 2, Channel 3");
}

/// MIDI 1.0 packets are translated: a Note On at velocity 0 is a Note Off.
#[test]
fn midi1_notes_play_and_a_velocity_of_zero_ends_them() {
    use tutti_nodes_contract::midi::{first_address, midi1_ump, note_number};
    use tutti_ump::midi1::U7;
    use tutti_ump::midi1::channel_voice::Message;
    let note = |frame, velocity| {
        let message = Message::NoteOn {
            note: note_number(60),
            velocity: U7::new(velocity).unwrap(),
        };
        timed(frame, midi1_ump(first_address(), message))
    };
    let [left, _] = played([note(5, 100), note(40, 0)], 1);
    let want = |n| {
        if (5..40).contains(&n) {
            centred(&[60])
        } else {
            0.0
        }
    };
    assert_stream(&left, want, 1e-6, "midi 1.0");
}

/// The level cell is a gain over the whole output, and its control input moves it in decibels.
#[test]
fn the_level_and_its_control_input_scale_the_output() {
    let (node, controls) = Instrument::new(rules(4), One, Level::default());
    controls
        .level
        .store(tutti_units::Amplitude::new(0.5).unwrap());
    let instance = Instance::<f64>::new(node).with_events(0, [on(0, 60)]);
    // 20 log10(2) dB doubles the gain.
    let script = [Step::new(
        BLOCK,
        Source::Silence,
        Source::Constant(20.0 * 2.0_f64.log10()),
    )];
    let rendered = render(instance, crate::support::SHAPE, Default::default(), &script);
    assert_stream(&rendered[0][..BLOCK], |_| centred(&[60]), 1e-9, "level");
}
