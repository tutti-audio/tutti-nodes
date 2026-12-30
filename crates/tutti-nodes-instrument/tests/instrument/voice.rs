//! A voice written on the public API: what it reads of its channel, what it writes, and what the
//! instrument does to it.

use std::f64::consts::FRAC_PI_4;

use crate::keys::{MELODY, PAN, RHYTHM, keyed, note};
use crate::support::{
    One, SHAPE, assert_stream, control, every_stream, off, on, rules, sent, sysex,
};
use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_graph_contract::{Instance, process_does_not_allocate};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::midi::{note_number, pitch_bend};
use tutti_nodes_instrument::{
    CUT_FADE, GAIN_RAMP, Instrument, InstrumentVoice, MelodicPatch, SynthVoice, VoiceChannel,
    VoiceOutputs,
};
use tutti_ump::Ump;
use tutti_ump::midi1::MidiChannel;
use tutti_ump::midi1::U7;
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_ump::midi1::parameter_number::Nrpn;
use tutti_ump::midi2::{ChannelVoice, ControlValue, Velocity};
use tutti_ump::soundfont_nrpn;
use tutti_units::{Amplitude, SampleRate, Semitones};
use tutti_voice_allocation::{Glide, NoteControl, NoteStart, NoteVoice, VoicePitch};

/// A value for each of the six planes, read from the note's channel and its Polyphonic Key
/// Pressure.
type Reading = fn(&VoiceChannel<'_>, f64) -> [f64; 6];

/// A voice that writes what it reads: each plane its own constant while the key is down, and
/// nothing to a plane whose reading is zero. It applies no law of its own.
#[derive(Clone, Debug)]
struct Probe {
    read: Reading,
    on: bool,
    pressure: f64,
}

impl NoteVoice for Probe {
    type Context = ();

    fn start(&mut self, _: &NoteStart, (): &()) {
        self.on = true;
        self.pressure = 0.0;
    }

    fn retarget(&mut self, _: VoicePitch, _: Velocity, _: ControlValue, _: Option<Glide>) {}

    fn tune(&mut self, _: Semitones) {}

    fn release(&mut self, _: Velocity) {
        self.on = false;
    }

    fn damp(&mut self) {
        self.on = false;
    }

    fn control(&mut self, control: NoteControl) {
        if let NoteControl::Pressure(pressure) = control {
            self.pressure = f64::from(pressure.to_u7().get()) / 127.0;
        }
    }

    fn level(&self) -> Amplitude {
        Amplitude::UNITY
    }
}

impl InstrumentVoice for Probe {
    fn prepare(&mut self, _: SampleRate) {
        self.on = false;
    }

    fn render<F: Float>(&mut self, channel: &VoiceChannel<'_>, (): &(), out: VoiceOutputs<'_, F>) {
        if !self.on {
            return;
        }
        let [main_left, main_right] = out.main;
        let [reverb_left, reverb_right] = out.reverb;
        let [chorus_left, chorus_right] = out.chorus;
        let planes = [
            main_left,
            main_right,
            reverb_left,
            reverb_right,
            chorus_left,
            chorus_right,
        ];
        for (plane, value) in planes.into_iter().zip((self.read)(channel, self.pressure)) {
            if value != 0.0 {
                plane.fill(F::from_design(value));
            }
        }
    }

    fn is_at_rest(&self) -> bool {
        !self.on
    }
}

/// CC 21, the pitch wheel, the bend range in hundreds of semitones, what NRPN moves generator 8
/// by in thousands, Channel Pressure and Polyphonic Key Pressure.
fn controllers(channel: &VoiceChannel<'_>, pressure: f64) -> [f64; 6] {
    let state = channel.controllers;
    let cc21 = state.controller(ControllerNumber::new(21).unwrap());
    let generator = Nrpn::new(U7::new(120).unwrap(), U7::new(8).unwrap());
    let offset = state
        .assignable(generator)
        .map_or(0, soundfont_nrpn::offset);
    [
        f64::from(cc21.to_u7().get()) / 127.0,
        state.pitch_bend().get(),
        state.pitch_bend_sensitivity().get() / 100.0,
        f64::from(offset) / 1000.0,
        state.pressure().get(),
        pressure,
    ]
}

/// The key's Pan as messages set it, and with the Drum Set's preset: each its value and one, in
/// thousands, and zero where there is none.
fn pans(channel: &VoiceChannel<'_>, _: f64) -> [f64; 6] {
    let thousandths = |pan: Option<U7>| pan.map_or(0.0, |pan| f64::from(pan.get() + 1) / 1000.0);
    let set = thousandths(channel.key_controls.pan);
    [set, thousandths(channel.key_pan), 0.0, 0.0, 0.0, 0.0]
}

fn probe(polyphony: usize, read: Reading) -> Instrument<Probe, One> {
    let channel = MidiChannel::new(RHYTHM).unwrap();
    let rules = rules(polyphony).with_rhythm_channels([channel].into_iter().collect());
    let voice = Probe {
        read,
        on: false,
        pressure: 0.0,
    };
    Instrument::new(rules, One, voice).0
}

fn played(
    polyphony: usize,
    read: Reading,
    events: Vec<Timed<Ump>>,
    blocks: usize,
) -> [Vec<f64>; 6] {
    let instance = Instance::new(probe(polyphony, read)).with_events(0, events);
    every_stream::<f64>(instance, blocks)
}

/// CC 21 at 100, the wheel half way up, a bend range of 12 semitones, generator 8 moved by 133,
/// and both pressures, each at its own frame.
fn told() -> Vec<Timed<Ump>> {
    let mut events = vec![on(0, 60), control(128, 21, 100)];
    events.push(sent(192, pitch_bend(0xC000_0000)));
    events.extend([(101, 0), (100, 0), (6, 12)].map(|(number, value)| control(256, number, value)));
    // SoundFont 2.04 section 9.6: MSB 120, the generator, then the Data Entry, LSB first.
    events.extend(
        [(99, 120), (98, 8), (38, 5), (6, 0x41)].map(|(number, value)| control(320, number, value)),
    );
    events.push(sent(
        384,
        ChannelVoice::ChannelPressure(ControlValue::from(U7::new(64).unwrap())),
    ));
    events.push(sent(
        448,
        ChannelVoice::PolyPressure {
            note: note_number(60),
            value: ControlValue::from(U7::new(32).unwrap()),
        },
    ));
    events
}

/// What [`told`] leaves on each plane, and the frame it is there from.
const TOLD: [(usize, f64); 6] = [
    (128, 100.0 / 127.0),
    (192, 0.5),
    (256, 0.12),
    (320, 0.133),
    // Channel Pressure 64 is the middle of the 32-bit range (M2-115).
    (384, 0.5),
    (448, 32.0 / 127.0),
];

/// Every plane a voice writes comes out as it wrote it, left and right apart, with what its
/// channel was told from the message's frame. Volume, Expression, Pan and the send levels are
/// the voice's to read: the instrument applies none of them.
#[test]
fn a_voice_reads_its_channel_and_writes_every_plane_with_no_law_applied() {
    let mut events: Vec<_> = [7, 10, 11, 91, 93]
        .map(|number| control(0, number, 0))
        .into();
    events.extend(told());
    events.sort_by_key(|event| event.offset);
    events.push(control(512, 21, 0));
    let streams = played(1, controllers, events, 10);
    // The wheel rests at 0 and the range at 2 semitones before their messages.
    let before = [0.0, 0.0, 0.02, 0.0, 0.0, 0.0];
    for (plane, (stream, (from, value))) in streams.iter().zip(TOLD).enumerate() {
        let want = |n: usize| {
            if plane == 0 && n >= 512 {
                0.0
            } else if n >= from {
                value
            } else {
                before[plane]
            }
        };
        assert_stream(stream, want, 1e-4, &format!("plane {plane}"));
    }
}

/// GM2 section 4.1: Master Volume is over every voice, on the main output and both sends.
#[test]
fn master_volume_is_over_every_plane_of_a_voice() {
    let mut events = told();
    // Half way, 0x2000 of 0x3FFF, at frame 640.
    events.extend(sysex(
        640,
        &[0xF0, 0x7F, 0x7F, 0x04, 0x01, 0x00, 0x40, 0xF7],
    ));
    let streams = played(1, controllers, events, 20);
    let half = (f64::from(0x2000) / f64::from(0x3FFF)).powi(2);
    for (plane, (stream, (_, value))) in streams.iter().zip(TOLD).enumerate() {
        assert_stream(
            &stream[900..],
            |_| value * half,
            1e-4,
            &format!("plane {plane}"),
        );
    }
}

/// Half of full scale on every plane.
fn flat(_: &VoiceChannel<'_>, _: f64) -> [f64; 6] {
    [0.5; 6]
}

/// The Master Balance message of `value` (Universal Real Time, Device Control 02), at `frame`.
fn balance(frame: u64, value: u16) -> Vec<Timed<Ump>> {
    let [lsb, msb] = [(value & 0x7F) as u8, (value >> 7) as u8];
    sysex(frame, &[0xF0, 0x7F, 0x7F, 0x04, 0x02, lsb, msb, 0xF7])
}

/// The six planes of a note at half scale under a Master Balance of `value`, from frame 640.
fn balanced(value: u16) -> [Vec<f64>; 6] {
    let mut events = vec![on(0, 60)];
    events.extend(balance(640, value));
    played(1, flat, events, 20)
}

/// MIDI 1.0 Detailed Specification p.57: Master Balance is over the whole device. Below the
/// centre the right side of every output falls as the square of the way still to go to the end,
/// and the left stays.
#[test]
fn master_balance_below_the_centre_quietens_the_right_of_every_output() {
    for value in [0x1000, 0x0800, 0x0000] {
        let right = (f64::from(value) / 8192.0).powi(2);
        for (plane, stream) in balanced(value).iter().enumerate() {
            let side = if plane % 2 == 0 { 1.0 } else { right };
            let what = format!("plane {plane} at {value:#06x}");
            assert_stream(&stream[..640], |_| 0.5, 1e-9, &what);
            assert_stream(&stream[900..], |_| 0.5 * side, 1e-9, &what);
        }
    }
}

/// Above the centre the left side falls, over the 8191 steps to the far end, and the right stays.
#[test]
fn master_balance_above_the_centre_quietens_the_left_of_every_output() {
    for value in [0x3000, 0x3800, 0x3FFF] {
        let left = (f64::from(0x3FFF - value) / 8191.0).powi(2);
        for (plane, stream) in balanced(value).iter().enumerate() {
            let side = if plane % 2 == 0 { left } else { 1.0 };
            let what = format!("plane {plane} at {value:#06x}");
            assert_stream(&stream[900..], |_| 0.5 * side, 1e-9, &what);
        }
    }
}

/// A sounding note moves to a new balance in a straight line over [`GAIN_RAMP`] from the
/// message's frame.
#[test]
fn a_sounding_note_reaches_a_new_balance_over_the_gain_ramp() {
    let ramp = (GAIN_RAMP.get() * 48_000.0) as usize;
    let [left, right, ..] = balanced(0x0000);
    let want = |n: usize| {
        let along = (n + 1).saturating_sub(640).min(ramp) as f64 / ramp as f64;
        0.5 * (1.0 - along)
    };
    assert_stream(&left, |_| 0.5, 1e-9, "left");
    assert_stream(&right, want, 1e-9, "right");
}

/// A note cut under a balance fades at it, and one struck under it starts at it.
#[test]
fn a_note_cut_under_a_balance_fades_at_it() {
    let mut events = balance(0, 0x1000);
    events.extend([on(0, 60), control(100, 120, 0)]);
    let [left, right, ..] = played(1, flat, events, 8);
    let fade = CUT_FADE.get();
    let want = |n: usize| {
        let fallen = n.saturating_sub(100).min(fade);
        0.5 * (fade - fallen) as f64 / fade as f64
    };
    assert_stream(&left, want, 1e-9, "left");
    assert_stream(&right, |n| 0.25 * want(n), 1e-9, "right");
}

/// A note silenced at once is rendered for its fade with its channel as the note last had it,
/// whatever came with the message that silenced it.
#[test]
fn a_fading_note_reads_the_channel_as_it_last_sounded() {
    let events = vec![
        control(0, 21, 100),
        on(0, 60),
        control(100, 21, 10),
        on(100, 62),
    ];
    let [left, ..] = played(1, controllers, events, 8);
    let fade = CUT_FADE.get();
    let want = |n: usize| {
        if n < 100 {
            100.0 / 127.0
        } else {
            let fading = fade.saturating_sub(n - 100) as f64 / fade as f64;
            10.0 / 127.0 + 100.0 / 127.0 * fading
        }
    };
    assert_stream(&left, want, 1e-4, "left");
}

/// GM2 section 4.8 and Appendix B: the key controls a voice reads hold what messages set, and no
/// preset of the Drum Set, which is in the key's Pan beside them.
#[test]
fn a_drum_sets_preset_pan_is_not_among_the_key_controls() {
    // Appendix B's Pan of key 42 of the Standard Set is 84.
    let [set, preset, ..] = played(1, pans, vec![note(0, RHYTHM, 42)], 4);
    assert_stream(&set, |_| 0.0, 0.0, "no message");
    assert_stream(&preset, |_| 0.085, 1e-9, "the preset");

    let mut events = vec![note(0, RHYTHM, 42)];
    events.extend(keyed(64, RHYTHM, 42, &[(PAN, 1)]));
    let [set, preset, ..] = played(1, pans, events, 4);
    let from_the_message = |before: f64| move |n: usize| if n < 64 { before } else { 0.002 };
    assert_stream(&set, from_the_message(0.0), 1e-9, "a message");
    assert_stream(&preset, from_the_message(0.085), 1e-9, "over the preset");

    let mut events = keyed(0, MELODY, 42, &[(PAN, 1)]);
    events.push(note(0, MELODY, 42));
    let [set, preset, ..] = played(1, pans, events, 2);
    assert_stream(&set, |_| 0.0, 0.0, "a Melody Channel");
    assert_stream(&preset, |_| 0.0, 0.0, "a Melody Channel");
}

/// The six planes of a `SynthVoice`, one voice, playing `events`.
fn synth(events: Vec<Timed<Ump>>, blocks: usize) -> [Vec<f64>; 6] {
    let (voice, _) = SynthVoice::new();
    let (node, _) = Instrument::new(rules(1), MelodicPatch, voice);
    every_stream::<f64>(Instance::new(node).with_events(0, events), blocks)
}

/// The synth voice takes its channel's Volume, Pan and Reverb Send Level (GM2 sections 3.3.4 to
/// 3.3.6 and 3.3.19, RP-036).
#[test]
fn the_synth_voice_takes_its_channels_level_pan_and_send() {
    let [centre, _, centre_reverb, ..] = synth(vec![on(0, 60)], 8);
    assert!(centre.iter().any(|&y| y.abs() > 0.05), "the note sounds");
    let events = vec![
        control(0, 7, 64),
        control(0, 10, 0),
        control(0, 91, 127),
        on(0, 60),
    ];
    let [left, right, reverb, ..] = synth(events, 8);
    // Hard left is the whole signal, where the centre is cos(pi/4) of it.
    let ratio = (64.0 / 100.0_f64).powi(2) / FRAC_PI_4.cos();
    assert_stream(&left, |n| centre[n] * ratio, 2e-4, "left");
    assert_stream(&right, |_| 0.0, 1e-12, "right");
    assert_stream(&reverb, |n| left[n], 1e-12, "reverb");
    assert_stream(
        &centre_reverb,
        |n| centre[n] * 40.0 / 127.0,
        1e-12,
        "initial send",
    );
}

/// A new note of a `SynthVoice` is at its channel's gains at once, whatever the voice's last
/// note was at.
#[test]
fn a_synth_voice_taken_again_starts_at_its_channels_gains() {
    let events = vec![
        control(0, 10, 0),
        on(0, 60),
        off(64, 60),
        // Past the release of 200 ms: no voice sounds.
        control(12_800, 10, 127),
        on(12_800, 62),
    ];
    let [left, right, ..] = synth(events, 208);
    assert!(
        right[12_800..].iter().any(|&y| y.abs() > 0.05),
        "the note sounds"
    );
    assert_stream(&left[12_800..], |_| 0.0, 1e-12, "left");
}

fn phrase() -> Vec<Timed<Ump>> {
    let mut events = told();
    events.extend([on(500, 64), off(600, 60)]);
    events.extend(keyed(700, RHYTHM, 42, &[(PAN, 1)]));
    events.extend([note(700, RHYTHM, 42), on(900, 67), off(1_200, 64)]);
    events
}

#[test]
fn a_voice_that_reads_its_channel_allocates_nothing() {
    fn make<F: Float>() -> Instance<F> {
        Instance::new(probe(1, controllers))
            .with_events(0, phrase())
            .with_quiet_event_outputs()
    }
    let config = RenderConfig::default();
    process_does_not_allocate(make::<f32>, SHAPE, config).unwrap();
    process_does_not_allocate(make::<f64>, SHAPE, config).unwrap();
}

/// Control Change 88 is a part of the Note On that follows it (CA-031) and a controller all the
/// same: a voice reads it from its frame.
#[test]
fn a_voice_reads_part_of_a_sequence_at_its_frame() {
    let read: Reading = |channel, _| {
        let number = ControllerNumber::new(88).unwrap();
        let value = channel.controllers.controller(number).to_u7().get();
        [f64::from(value) / 127.0, 0.0, 0.0, 0.0, 0.0, 0.0]
    };
    let events = vec![on(0, 60), control(128, 88, 5)];
    let [left, ..] = played(1, read, events, 4);
    let want = |n| if n < 128 { 0.0 } else { 5.0 / 127.0 };
    assert_stream(&left, want, 1e-9, "CC 88");
}

/// A note cut while a gain of its own is still moving fades along that move, frame for frame.
#[test]
fn a_note_cut_while_the_master_gain_moves_fades_along_it() {
    let render = |cut: bool| {
        let mut events = vec![on(0, 60)];
        // Master Volume (Universal Real Time, Device Control 01).
        events.extend(sysex(
            100,
            &[0xF0, 0x7F, 0x7F, 0x04, 0x01, 0x00, 0x20, 0xF7],
        ));
        if cut {
            events.push(control(150, 120, 0));
        }
        let [left, ..] = played(1, flat, events, 8);
        left
    };
    let (whole, cut) = (render(false), render(true));
    assert!((whole[150] - whole[300]).abs() > 0.05, "the gain moves");
    let fade = CUT_FADE.get();
    let expected = |n: usize| {
        let fallen = n.saturating_sub(150).min(fade);
        whole[n] * (fade - fallen) as f64 / fade as f64
    };
    assert_stream(&cut, expected, 1e-9, "left");
}
