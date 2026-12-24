//! The piano note: the dsp's struck string, its ports, its pitch and its idle.

use crate::support::{blocks, cents, driven, partial, ring};
use crate::tail::{assert_idle_from_storage, rate};
use tutti_dsp_waveguide as dsp;
use tutti_dsp_waveguide::{Felt, HammerControls, StrikeSpeed};
use tutti_nodes_contract::{Instance, Source, Step, assert_same_bits};
use tutti_nodes_idle::Idle;
use tutti_nodes_resonator::{
    BridgeAdmittance, FeltExponent, FeltHysteresis, FeltStiffness, HammerMass, HighestPitch,
    Inharmonicity, LowestPitch, PianoNote, PianoNoteControls, StrikePosition, StringCount,
    StringImpedance,
};
use tutti_units::{Cents, Hz, Seconds};

/// The control inputs of a piano note.
pub(crate) const CONTROLS: usize = 14;

fn lowest() -> LowestPitch {
    LowestPitch::new(Hz::new(55.0)).expect("a pitch")
}

fn highest(hz: f64) -> HighestPitch {
    HighestPitch::new(Hz::new(hz)).expect("a pitch")
}

/// A note of `pitch` and `strings` strings, built up to 1 kHz.
fn piano(pitch: f64, strings: StringCount) -> (PianoNote<f64>, PianoNoteControls) {
    PianoNote::new(Hz::new(pitch), lowest(), highest(1_000.0), strings)
}

fn struck(strings: StringCount, controls: &dsp::StruckControls) -> dsp::StruckString<f64> {
    let mut note = dsp::StruckString::new(lowest(), highest(1_000.0), strings, rate());
    note.retarget(controls);
    note
}

/// The T60s of a piano's note at `pitch`: at the fundamental and at the higher point.
fn times(pitch: f64) -> (Seconds, dsp::DecayPoint) {
    let dsp::StringDecay::Times { fundamental, high } = dsp::StringDecay::piano_at(Hz::new(pitch))
    else {
        panic!("a piano's times");
    };
    (fundamental, high)
}

/// The dsp's note with a hammer of `hammer` thrown at each frame and speed of `strikes`.
fn dsp_played(
    mut note: dsp::StruckString<f64>,
    hammer: &HammerControls,
    strikes: &[(usize, f64)],
    frames: usize,
) -> Vec<f64> {
    (0..frames)
        .map(|n| {
            if let Some(&(_, speed)) = strikes.iter().find(|&&(at, _)| at == n) {
                note.strike(hammer, StrikeSpeed::new(speed).expect("a speed"));
            }
            note.tick()
        })
        .collect()
}

#[test]
fn a_piano_note_is_the_dsps_struck_string_and_a_strike_is_an_onset() {
    // A gate kept high for three blocks strikes once, at its speed; a soft one of 0.3 m/s, under the
    // level a gate is high at, strikes the ringing strings.
    let mut script = blocks(192, Source::Constant(2.5));
    script.extend(blocks(448, Source::Silence));
    script.extend(blocks(64, Source::Constant(0.3)));
    script.extend(blocks(4_096, Source::Silence));
    let (node, _controls) = piano(220.0, StringCount::Three);
    let out = ring(Instance::new(node), CONTROLS, &script);
    let controls = dsp::StruckControls {
        frequency: Hz::new(220.0),
        ..dsp::StruckControls::DEFAULT
    };
    let want = dsp_played(
        struck(StringCount::Three, &controls),
        &HammerControls::DEFAULT,
        &[(0, 2.5), (640, 0.3)],
        out.len(),
    );
    assert!(out[..640].iter().any(|y| y.abs() > 1.0), "no blow");
    assert_same_bits(&out, &want, "the dsp's note");
    // A strike between two points of the grid lands on its own frame.
    let (node, _controls) = piano(220.0, StringCount::Three);
    let out = ring(
        Instance::new(node),
        CONTROLS,
        &blocks(1_024, Source::Impulse(101)),
    );
    let want = dsp_played(
        struck(StringCount::Three, &controls),
        &HammerControls::DEFAULT,
        &[(101, 1.0)],
        out.len(),
    );
    assert_same_bits(&out, &want, "a strike at frame 101");
}

#[test]
fn the_hammers_cells_and_inputs_are_what_strikes() {
    let script = blocks(2_048, Source::Impulse(0));
    // What each control input adds to the default hammer's mass, stiffness, exponent, hysteresis
    // and relaxation time.
    let offsets = [-3.9e-3, -9.5e9, 0.5, 0.3, 1.9e-4];
    let default = HammerControls::DEFAULT;
    let relaxation = Seconds::new(default.felt.relaxation.get().get() + offsets[4]);
    let hammer = HammerControls {
        mass: HammerMass::new(default.mass.get() + offsets[0]).unwrap(),
        felt: Felt {
            stiffness: FeltStiffness::new(default.felt.stiffness.get() + offsets[1]).unwrap(),
            exponent: FeltExponent::new(default.felt.exponent.get() + offsets[2]).unwrap(),
            hysteresis: FeltHysteresis::new(default.felt.hysteresis.get() + offsets[3]).unwrap(),
            relaxation: dsp::FeltRelaxation::new(relaxation).unwrap(),
        },
    };
    let want = dsp_played(
        struck(
            StringCount::One,
            &dsp::StruckControls {
                frequency: Hz::new(220.0),
                ..dsp::StruckControls::DEFAULT
            },
        ),
        &hammer,
        &[(0, 1.0)],
        2_048,
    );
    let (node, controls) = piano(220.0, StringCount::One);
    controls.mass.store(hammer.mass);
    controls.stiffness.store(hammer.felt.stiffness);
    controls.exponent.store(hammer.felt.exponent);
    controls.hysteresis.store(hammer.felt.hysteresis);
    controls.relaxation.store(relaxation);
    let out = ring(Instance::new(node), CONTROLS, &script);
    assert_same_bits(&out, &want, "the cells");
    // The same hammer from the default cells and what each control input adds.
    let mut script = script;
    for (i, offset) in offsets.into_iter().enumerate() {
        script = driven(script, 9 + i, Source::Constant(offset));
    }
    let (node, _controls) = piano(220.0, StringCount::One);
    let out = ring(Instance::new(node), CONTROLS, &script);
    assert_same_bits(&out, &want, "the control inputs");
}

/// Sets a cell of a note to its value plus an offset.
type Moved = fn(&PianoNoteControls, f64);

#[test]
fn each_control_input_of_a_piano_notes_strings_adds_to_its_cell() {
    // The cells start at a piano's figures for the pitch the note is built with.
    let (decay, high) = times(220.0);
    let cases: [(&str, f64, Moved); 9] = [
        ("pitch, in octaves", 1.0, |c, d| {
            c.pitch.store(Hz::new(220.0 * d.exp2()));
        }),
        ("first detune", 7.0, |c, d| {
            c.detune[0].store(Cents::new(-0.5 + d))
        }),
        ("second detune", 7.0, |c, d| {
            c.detune[1].store(Cents::new(0.5 + d))
        }),
        ("third detune", 7.0, |c, d| c.detune[2].store(Cents::new(d))),
        ("impedance", 1.5, |c, d| {
            c.impedance.store(StringImpedance::new(2.06 + d).unwrap());
        }),
        ("decay", 0.1 - decay.get(), |c, d| {
            c.decay.store(Seconds::new(times(220.0).0.get() + d));
        }),
        ("high decay", 0.05 - high.time.get(), |c, d| {
            c.high_decay
                .store(Seconds::new(times(220.0).1.time.get() + d));
        }),
        ("position", 0.25, |c, d| {
            c.position.store(StrikePosition::new(0.12 + d).unwrap());
        }),
        ("bridge", 0.05, |c, d| {
            let piano = dsp::BridgeAdmittance::piano_at(Hz::new(220.0)).get();
            c.bridge.store(BridgeAdmittance::new(piano + d).unwrap());
        }),
    ];
    let script = blocks(4_096, Source::Impulse(0));
    let plain = {
        let (node, _controls) = piano(220.0, StringCount::Three);
        ring(Instance::new(node), CONTROLS, &script)
    };
    for (index, (what, offset, moved)) in cases.into_iter().enumerate() {
        let (node, controls) = piano(220.0, StringCount::Three);
        moved(&controls, offset);
        let cell = ring(Instance::new(node), CONTROLS, &script);
        let (node, _controls) = piano(220.0, StringCount::Three);
        let driven = driven(script.clone(), index, Source::Constant(offset));
        let input = ring(Instance::new(node), CONTROLS, &driven);
        assert!(cell != plain, "{what}: the cell does nothing");
        assert_same_bits(&input, &cell, what);
    }
}

#[test]
fn a_piano_note_sounds_its_pitch_and_its_stiffness() {
    let (pitch, b) = (220.0, 1e-3);
    let (node, controls) = piano(pitch, StringCount::One);
    controls.inharmonicity.store(Inharmonicity::new(b).unwrap());
    let out = ring(
        Instance::new(node),
        CONTROLS,
        &blocks(52_224, Source::Impulse(0)),
    );
    let ringing = &out[4_096..];
    for n in [1.0, 3.0, 5.0] {
        // A stiff string's `n`th partial, with its fundamental at the pitch.
        let want = n * pitch * ((1.0 + b * n * n) / (1.0 + b)).sqrt();
        let (got, amplitude) = partial(ringing, want);
        assert!(amplitude > 0.01, "partial {n}: {amplitude}");
        let off = cents(got, want);
        assert!(off.abs() <= 3.0, "partial {n}: {got} Hz, {off} cents off");
    }
    // The fifth partial of an ideal string is far under the stiff one's.
    let stiff = 5.0 * pitch * ((1.0 + 25.0 * b) / (1.0 + b)).sqrt();
    assert!(cents(stiff, 5.0 * pitch) > 15.0);
}

#[test]
fn a_piano_note_reports_idle_from_what_its_strings_store() {
    let (decay, high) = (Seconds::new(0.5), Seconds::new(0.2));
    let (node, controls) = piano(220.0, StringCount::Three);
    controls.decay.store(decay);
    controls.high_decay.store(high);
    let string = struck(
        StringCount::Three,
        &dsp::StruckControls {
            frequency: Hz::new(220.0),
            decay: dsp::StringDecay::Times {
                fundamental: decay,
                high: dsp::DecayPoint {
                    frequency: Hz::new(4_000.0),
                    time: high,
                },
            },
            ..dsp::StruckControls::DEFAULT
        },
    );
    let mut script = blocks(64, Source::Constant(2.0));
    script.extend(blocks(9_600, Source::Silence));
    assert_idle_from_storage(
        "piano",
        Instance::new(node),
        CONTROLS,
        script,
        (string, false),
        |(string, high), x| {
            if x > 0.0 && !*high {
                string.strike(&HammerControls::DEFAULT, StrikeSpeed::new(x).unwrap());
            }
            *high = x > 0.0;
            string.tick()
        },
        |(string, _)| string.tail(Idle::FLOOR),
        1.5,
    );
}

/// A note of one string at 220 Hz that rings for `decay` seconds, `b` in its stiffness cell, and
/// its cells.
fn stiff(b: f64, decay: f64) -> (Instance<f64>, PianoNoteControls) {
    let (node, controls) = piano(220.0, StringCount::One);
    controls.inharmonicity.store(Inharmonicity::new(b).unwrap());
    controls.decay.store(Seconds::new(decay));
    controls.high_decay.store(Seconds::new(decay));
    (Instance::new(node), controls)
}

/// `instance` with `b` written to its stiffness cell before frame `at`.
fn written(
    instance: Instance<f64>,
    controls: &PianoNoteControls,
    at: u64,
    b: f64,
) -> Instance<f64> {
    let cell = controls.inharmonicity.clone();
    let b = Inharmonicity::new(b).unwrap();
    instance.with_tweak_at(at, move || cell.store(b))
}

/// `frames` frames with a strike at frame 0 and one at frame `second`, in blocks of 64.
fn twice(frames: usize, second: u64) -> Vec<Step> {
    let mut script = blocks(frames, Source::Impulse(second));
    script[0] = script[0].with_signal(0, Source::Impulse(0));
    script
}

#[test]
fn a_stiffness_written_while_a_note_rings_leaves_it_as_it_is() {
    // Struck again at frame 8 192, still ringing: the note keeps its stiffness through that too.
    let script = twice(24_000, 8_192);
    let (plain, _controls) = stiff(1e-4, 1.0);
    let want = ring(plain, CONTROLS, &script);
    let (node, controls) = stiff(1e-4, 1.0);
    let got = ring(written(node, &controls, 4_096, 1e-2), CONTROLS, &script);
    assert_same_bits(&got, &want, "written while ringing");
}

#[test]
fn a_stiffness_written_is_in_force_at_the_next_note_from_rest() {
    // The first note is at rest long before the second, struck off the grid.
    let second = 96_007;
    let script = twice(96_007 + 16_384, second);
    let (node, controls) = stiff(1e-4, 0.3);
    let got = ring(written(node, &controls, 4_096, 4e-3), CONTROLS, &script);
    let second = second as usize;
    assert!(got[second - 4_096..second].iter().all(|&y| y == 0.0));
    let new: f64 = 4e-3;
    for n in [1.0, 4.0] {
        // A stiff string's `n`th partial, with its fundamental at the pitch: 3 % over the old
        // stiffness's at the fourth.
        let want = n * 220.0 * ((1.0 + new * n * n) / (1.0 + new)).sqrt();
        let (at, amplitude) = partial(&got[second + 256..], want);
        assert!(amplitude > 1e-3, "partial {n}: {amplitude}");
        let off = cents(at, want);
        assert!(off.abs() <= 8.0, "partial {n}: {at} Hz, {off} cents off");
    }
}
