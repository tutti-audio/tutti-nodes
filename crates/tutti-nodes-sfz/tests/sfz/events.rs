//! What the messages that are no note do.

use arc_lend::Publisher;
use tutti_music::MeterMap;
use tutti_nodes_sfz::{CUT_FADE, SfzConfig, SfzNode};
use tutti_tempo::TempoMap;
use tutti_timeline::Transport;
use tutti_ump::midi1::channel_voice::{self, NoteNumber};
use tutti_ump::midi1::system::{self, RealTime};
use tutti_ump::midi1::{U7, U14};
use tutti_ump::{Group, Message};
use tutti_units::{Amplitude, Bpm, Losses, SampleRate, Samples};

use crate::support::*;

fn tone(tenths: u8, more: &str) -> String {
    format!("<region> sample=c{tenths}.wav amp_veltrack=0 {more}\n")
}

#[test]
fn all_sound_off_fades_over_the_cut() {
    let fade = CUT_FADE.get();
    let mut rig = Rig::new(&tone(5, "key=60 ampeg_release=1"), config(8));
    let out = rig.play(
        1_000,
        &[control(0, 64, 127), on(0, 60), control(500, 120, 0)],
    );
    near(out[499], level(0.5));
    for k in [0, fade / 2, fade - 1] {
        near(out[500 + k], level(0.5) * (fade - k) as f64 / fade as f64);
    }
    assert!(out[500 + fade..].iter().all(|&y| y == 0.0));
}

/// A fade is sound still to come, though no voice is left: a new level is reached in a line under
/// it.
#[test]
fn a_new_level_under_a_fade_does_not_jump() {
    let fade = CUT_FADE.get();
    let mut rig = Rig::new(&tone(5, "key=60"), config(8));
    rig.play_in(64, 128, &[on(0, 60), control(100, 120, 0)]);
    rig.controls.level.store(Amplitude::clamped(0.25));
    let out = rig.play_in(64, 64, &[]);
    // The first frame of the line is still near the old level.
    let old = level(0.5) * (fade - 28) as f64 / fade as f64;
    assert!(out[0] > 0.9 * old, "{} for {old}", out[0]);
}

/// A voice that gave no frame has nothing to fade.
#[test]
fn a_note_cut_at_its_own_frame_is_silent() {
    let mut rig = Rig::new(&tone(5, "key=60"), config(8));
    let out = rig.play(300, &[on(100, 60), control(100, 120, 0)]);
    assert!(out.iter().all(|&y| y == 0.0));
}

#[test]
fn all_notes_off_releases_and_a_pedal_keeps() {
    let mut rig = Rig::new(&tone(5, "key=60"), config(8));
    let out = rig.play(
        1_000,
        &[
            control(0, 64, 127),
            on(0, 60),
            control(200, 123, 0),
            control(600, 64, 0),
        ],
    );
    near(out[599], level(0.5));
    assert_eq!(out[700], 0.0);
    let out = rig.play(600, &[on(0, 60), control(200, 123, 0)]);
    near(out[199], level(0.5));
    assert_eq!(out[300], 0.0);
}

/// RP-015: Reset All Controllers lets the pedal up.
#[test]
fn reset_all_controllers_lets_the_pedal_up() {
    let mut rig = Rig::new(&tone(5, "key=60"), config(8));
    let out = rig.play(
        1_000,
        &[
            control(0, 64, 127),
            on(0, 60),
            off(200, 60),
            control(600, 121, 0),
        ],
    );
    near(out[599], level(0.5));
    assert_eq!(out[700], 0.0);
}

/// RP-015 centres the wheel and lets the channel pressure go.
#[test]
fn reset_all_controllers_centres_the_wheel_and_the_pressure() {
    let text = tone(5, "key=60 hichanaft=0");
    let mut rig = Rig::new(&text, config(8));
    let pressed = midi1(
        0,
        channel_voice::Message::ChannelPressure(U7::new(100).unwrap()),
    );
    near(rig.play(100, &[pressed, on(1, 60)])[99], 0.0);
    near(
        rig.play(100, &[control(0, 121, 0), on(1, 60)])[99],
        level(0.5),
    );

    let text = "<region> sample=ramp.wav key=60 amp_veltrack=0 bend_up=1200";
    let top = midi1(0, channel_voice::Message::PitchBend(U14::MAX));
    let mut rig = Rig::new(text, config(8));
    let out = rig.play(2_000, &[top, control(1, 121, 0), on(2, 60)]);
    let rate = (out[1_999] - out[999]) / level(1_000.0 / 100_000.0);
    assert!((rate - 1.0).abs() < 1e-3, "{rate}");
}

/// All Sound Off is of its channel.
#[test]
fn all_sound_off_leaves_the_other_channels() {
    let mut rig = Rig::new(&tone(5, "key=60"), config(8));
    let cut = on_channel_control(1, 120, 0);
    near(
        rig.play(300, &[on(0, 60), on_channel(0, 1, 60)])[299],
        2.0 * level(0.5),
    );
    near(rig.play(300, &[cut])[299], level(0.5));
}

/// A System Reset ends Active Sensing: silence after it releases nothing.
#[test]
fn a_system_reset_ends_active_sensing() {
    let real_time = |frame, message| {
        let message = system::Message::RealTime(message);
        tutti_nodes_contract::midi::timed(frame, Message::System(Group::MIN, message).into())
    };
    let mut rig = Rig::new(&tone(5, "key=60"), config(8));
    let events = [
        real_time(0, RealTime::ActiveSensing),
        real_time(1, RealTime::Reset),
        on(2, 60),
    ];
    near(rig.play(17_000, &events)[16_999], level(0.5));
}

/// A System Reset cuts what sounds, forgets the keys and gives the channels the file's
/// controllers again.
#[test]
fn a_reset_gives_the_file_its_controllers_again() {
    let message = [system_reset(0)];
    let text = "<control> set_cc1=127\n".to_owned() + &tone(5, "key=60 amplitude_oncc1=100");
    let mut rig = Rig::new(&text, config(8));
    let out = rig.play(300, &[on(0, 60)]);
    near(out[299], level(0.5));
    let out = rig.play(300, &message);
    near(out[0], level(0.5));
    assert_eq!(out[299], 0.0);
    let out = rig.play(300, &[control(0, 1, 0), on(0, 60)]);
    assert_eq!(out[299], 0.0);
    let out = rig.play(300, &message);
    assert_eq!(out[299], 0.0);
    let out = rig.play(300, &[on(0, 60)]);
    near(out[299], level(0.5));
}

/// More than 330 ms with no message after Active Sensing releases every key and pedal.
#[test]
fn a_silent_input_releases_the_keys() {
    let sensing = system::Message::RealTime(RealTime::ActiveSensing);
    let sensing = tutti_nodes_contract::midi::timed(0, Message::System(Group::MIN, sensing).into());
    let mut rig = Rig::new(&tone(5, "key=60"), config(8));
    let out = rig.play(17_000, &[sensing, control(1, 64, 127), on(2, 60)]);
    // 330 ms and a microsecond after frame 2: frame 15 843.
    near(out[15_800], level(0.5));
    assert_eq!(out[16_000], 0.0);
}

/// The silence lifts the damper and the sostenuto, which is a move of CC 64 and 66 as `on_locc`
/// hears it. The soft pedal is no part of what holds a note, and stays down.
#[test]
fn a_silent_input_lifts_the_damper_and_the_sostenuto_alone() {
    let sensing = system::Message::RealTime(RealTime::ActiveSensing);
    let sensing = tutti_nodes_contract::midi::timed(0, Message::System(Group::MIN, sensing).into());
    let text = tone(5, "on_locc64=0 on_hicc64=0")
        + &tone(3, "on_locc66=0 on_hicc66=0")
        + &tone(2, "on_locc67=0 on_hicc67=0");
    let mut rig = Rig::new(&text, config(8));
    let down = [64, 66, 67].map(|number| control(1, number, 127));
    let out = rig.play(17_000, &[[sensing].as_slice(), &down].concat());
    assert_eq!(out[15_800], 0.0);
    near(out[16_000], level(0.8));
}

/// A pedal comes up on the channels where it was down and on no other: the damper of channel 1 and
/// the sostenuto of channel 2 leave channel 1's CC 66 unmoved, so its `stop_locc66` stops nothing.
#[test]
fn a_silent_input_moves_each_pedal_on_its_own_channel() {
    let sensing = system::Message::RealTime(RealTime::ActiveSensing);
    let sensing = tutti_nodes_contract::midi::timed(0, Message::System(Group::MIN, sensing).into());
    let text = tone(
        5,
        "key=60 lochan=1 hichan=1 ampeg_release=30 stop_locc66=0 stop_hicc66=0",
    );
    let mut rig = Rig::new(&text, config(8));
    let events = [
        sensing,
        on_channel_control(0, 64, 127),
        on_channel_control(1, 66, 127),
        on(2, 60),
    ];
    let out = rig.play(17_000, &events);
    near(out[15_800], level(0.5));
    assert!(
        out[16_000] > level(0.45),
        "still releasing: {}",
        out[16_000]
    );
}

/// Part of a parameter's sequence on one channel reaches no other message's channels: All Notes
/// Off after it releases its own channel alone.
#[test]
fn a_part_of_a_sequence_is_of_its_own_channel() {
    let mut rig = Rig::new(&tone(5, "key=60"), config(8));
    near(
        rig.play(300, &[on(0, 60), on_channel(0, 1, 60)])[299],
        2.0 * level(0.5),
    );
    // Registered Parameter Number MSB, on the second channel.
    let select = on_channel_control(1, 101, 0);
    let off = on_channel_control(0, 123, 0);
    near(rig.play(300, &[select, off])[299], level(0.5));
}

/// The curve of CC 7 is that of each channel, and `lochan` chooses by channel.
#[test]
fn each_channel_has_its_own_controllers_and_regions() {
    let text = tone(2, "key=60 lochan=1 hichan=1") + &tone(3, "key=60 lochan=2 hichan=2");
    let mut rig = Rig::new(&text, config(8));
    let out = rig.play(300, &[on_channel(0, 1, 60)]);
    near(out[299], level(0.3));
}

/// A MIDI 1.0 Note On at velocity 0 is a Note Off.
#[test]
fn a_note_on_at_velocity_zero_is_a_note_off() {
    let message = |velocity: u8| channel_voice::Message::NoteOn {
        note: NoteNumber::new(60).unwrap(),
        velocity: U7::new(velocity).unwrap(),
    };
    let mut rig = Rig::new(&tone(5, "key=60"), config(8));
    let out = rig.play(600, &[midi1(0, message(100)), midi1(200, message(0))]);
    near(out[199], level(0.5));
    assert_eq!(out[300], 0.0);
}

/// Its release velocity is 64, which `extensions/midi_ccs` gives as controller 132.
#[test]
fn a_note_on_at_velocity_zero_releases_at_64() {
    let message = |velocity: u8| channel_voice::Message::NoteOn {
        note: NoteNumber::new(60).unwrap(),
        velocity: U7::new(velocity).unwrap(),
    };
    let text = tone(
        5,
        "key=60 trigger=release_key rt_dead=on amplitude_oncc132=100",
    );
    let mut rig = Rig::new(&text, config(8));
    let events = [midi1(0, message(100)), midi1(100, message(0))];
    near(rig.play(600, &events)[599], level(0.5) * 64.0 / 127.0);
}

/// The wheel reaches `bend_up` cents, so the sample is read twice as fast at the top of an
/// octave.
#[test]
fn the_wheel_bends_by_the_regions_range() {
    let text = "<region> sample=ramp.wav key=60 amp_veltrack=0 bend_up=1200";
    let top = midi1(0, channel_voice::Message::PitchBend(U14::MAX));
    let mut rig = Rig::new(text, config(8));
    let out = rig.play(2_000, &[top, on(0, 60)]);
    let rate = (out[1_999] - out[999]) / level(1_000.0 / 100_000.0);
    // The wheel's top is 8191/8192 of its reach.
    let wanted = 2.0_f64.powf(8191.0 / 8192.0);
    assert!((rate - wanted).abs() < 1e-3, "{rate} for {wanted}");
}

/// `on_loccN` starts a region from the Control Change.
#[test]
fn a_controller_starts_its_region() {
    let mut rig = Rig::new(&tone(5, "on_locc20=127 on_hicc20=127"), config(8));
    let out = rig.play(600, &[control(100, 20, 127)]);
    assert_eq!(out[99], 0.0);
    near(out[599], level(0.5));
}

/// `opcodes/lobpm`: the region asks the tempo of the transport at the note.
#[test]
fn a_tempo_opcode_reads_the_transport() {
    let text = tone(5, "key=60 lobpm=100");
    let rate = SampleRate::new(f64::from(RATE)).unwrap();
    for (tempo, wanted) in [(90.0, 0.0), (120.0, level(0.5))] {
        let transport = Publisher::new(Transport::new(
            TempoMap::constant(Bpm::new(tempo).expect("a tempo")),
            MeterMap::default(),
            rate,
            Samples::new(1024),
        ));
        let (node, controls) = SfzNode::new(loaded(&text), config(8));
        let mut rig = Rig::from_node(node.with_transport(&transport), controls);
        near(rig.play(300, &[on(0, 60)])[299], wanted);
    }
    // With no transport there is no tempo.
    let mut rig = Rig::new(&text, SfzConfig::default());
    near(rig.play(300, &[on(0, 60)])[299], 0.0);
}

/// `opcodes/loprog`, `opcodes/lochanaft` and `opcodes/lopolyaft`: each asks its own message.
#[test]
fn the_other_channel_messages_reach_selection() {
    let program = midi1(
        0,
        channel_voice::Message::ProgramChange(U7::new(5).unwrap()),
    );
    let pressure = midi1(
        0,
        channel_voice::Message::ChannelPressure(U7::new(100).unwrap()),
    );
    let poly = midi1(
        0,
        channel_voice::Message::PolyphonicKeyPressure {
            note: NoteNumber::new(60).unwrap(),
            pressure: U7::new(100).unwrap(),
        },
    );
    for (opcodes, message) in [
        ("loprog=5 hiprog=5", program),
        ("lochanaft=100 hichanaft=100", pressure),
        ("lopolyaft=100 hipolyaft=100", poly),
    ] {
        let text = tone(5, &format!("key=60 {opcodes}"));
        let mut rig = Rig::new(&text, config(8));
        near(rig.play(100, &[on(0, 60)])[99], 0.0);
        near(rig.play(100, &[message, on(1, 60)])[99], level(0.5));
    }
}

/// A MIDI 1.0 value reads as its own number of 127ths.
#[test]
fn a_controller_value_is_exact() {
    let text = tone(5, "key=60 locc20=63 hicc20=63");
    for (value, wanted) in [(62, 0.0), (63, level(0.5)), (64, 0.0)] {
        let mut rig = Rig::new(&text, config(8));
        near(
            rig.play(100, &[control(0, 20, value), on(1, 60)])[99],
            wanted,
        );
    }
}

/// The node reads its own Group, and System Exclusive to its own Device ID or to all.
#[test]
fn a_message_for_another_is_not_read() {
    let note = tutti_ump::midi2::ChannelVoice::NoteOn {
        note: NoteNumber::new(60).unwrap(),
        velocity: tutti_ump::midi2::Velocity::CENTER,
        attribute: tutti_ump::midi2::Attribute::NoAttributeData,
    };
    let other = tutti_ump::Address {
        group: Group::new(1).unwrap(),
        channel: tutti_ump::midi1::MidiChannel::new(0).unwrap(),
    };
    let other =
        tutti_nodes_contract::midi::timed(0, tutti_nodes_contract::midi::midi2_ump(other, note));
    let mut rig = Rig::new(&tone(5, "key=60"), config(8));
    near(rig.play(100, &[other])[99], 0.0);
    near(rig.play(100, &[on(0, 60)])[99], level(0.5));
    // Master Volume to device 0x11, which the node, numbered 0x10, is not, then to its own.
    let mut own = config(8);
    own.device = tutti_universal_sysex::DeviceId::new(0x10).unwrap();
    let mut rig = Rig::new(&tone(5, "key=60"), own);
    let out = rig.play(300, &[on(0, 60)]);
    near(out[299], level(0.5));
    let halved = |device: u8| sysex(0, &[0xF0, 0x7F, device, 0x04, 0x01, 0x00, 0x40, 0xF7]);
    near(rig.play(300, &halved(0x11))[299], level(0.5));
    // General MIDI 2's square law: the square of the value's share of the largest.
    let square = (f64::from(0x2000) / 16_383.0).powi(2);
    near(rig.play(300, &halved(0x10))[299], level(0.5) * square);
}

/// 256 released keys can wait for a pedal; those past them end at once and are counted.
#[test]
fn a_key_that_finds_no_place_to_wait_is_counted() {
    let mut rig = Rig::new(&tone(1, "lokey=0 hikey=127 pitch_keytrack=0"), config(4));
    let mut events = Vec::new();
    for channel in 0..3 {
        events.push(on_channel_control(channel, 64, 127));
        for key in 0..100 {
            events.push(on_channel(0, channel, key));
            events.push(off_channel(channel, key));
        }
    }
    for chunk in events.chunks(100) {
        rig.play(64, chunk);
    }
    assert_eq!(rig.controls.losses().overflows, Losses::refused(300 - 256));
}

/// A transport of another rate than the graph's is not followed, and counted.
#[test]
fn a_transport_of_another_rate_is_counted() {
    let rate = SampleRate::new(f64::from(RATE)).unwrap();
    let at = |rate| {
        Transport::new(
            TempoMap::constant(Bpm::new(120.0).expect("a tempo")),
            MeterMap::default(),
            rate,
            Samples::new(1024),
        )
    };
    let transport = Publisher::new(at(rate));
    let (node, controls) = SfzNode::new(loaded(&tone(5, "key=60 lobpm=100")), config(8));
    let mut rig = Rig::from_node(node.with_transport(&transport), controls);
    near(rig.play(100, &[on(0, 60)])[99], level(0.5));
    transport.publish(at(SampleRate::HZ_44100));
    rig.play(100, &[on(0, 60)]);
    assert_ne!(rig.controls.losses().transport, Losses::refused(0));
}

#[test]
fn the_output_does_not_depend_on_the_block() {
    let text = tone(1, "lokey=60 hikey=64 pitch_keytrack=0 group=1")
        + &tone(2, "key=65 off_by=1 ampeg_release=0.02")
        + &tone(3, "key=60 trigger=release rt_decay=12");
    let events = [
        control(0, 7, 90),
        on(3, 60),
        on(100, 61),
        control(150, 64, 127),
        off(200, 60),
        on(333, 65),
        control(400, 64, 0),
        control(500, 120, 0),
        on(501, 62),
        control(700, 123, 0),
    ];
    let rendered = |block| Rig::new(&text, config(8)).play_in(block, 1_200, &events);
    let whole = rendered(512);
    assert!(whole.iter().any(|&y| y != 0.0));
    for block in [1, 7, 64, 333] {
        assert_eq!(rendered(block), whole, "blocks of {block}");
    }
}
