//! The piano note: the dsp's struck string, its ports, its pitch and its idle.

use crate::support::{blocks, cents, driven, partial, ring};
use crate::tail::{assert_idle_from_storage, rate};
use tutti_dsp_waveguide as dsp;
use tutti_dsp_waveguide::{Felt, HammerControls, StrikeSpeed};
use tutti_nodes_contract::{Instance, Source, assert_same_bits};
use tutti_nodes_idle::Idle;
use tutti_nodes_resonator::{
    BridgeCoupling, FeltExponent, FeltHysteresis, FeltStiffness, HammerMass, HighestPitch,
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
        ("decay", -7.9, |c, d| c.decay.store(Seconds::new(8.0 + d))),
        ("high decay", -0.95, |c, d| {
            c.high_decay.store(Seconds::new(1.0 + d))
        }),
        ("position", 0.25, |c, d| {
            c.position.store(StrikePosition::new(0.12 + d).unwrap());
        }),
        ("coupling", 0.05, |c, d| {
            c.coupling.store(BridgeCoupling::new(0.005 + d).unwrap());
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
    let (node, _controls) = piano(pitch, StringCount::One);
    let node = node.with_inharmonicity(Inharmonicity::new(b).unwrap());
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
            decay: Some(decay),
            high_decay: Some(high),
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
