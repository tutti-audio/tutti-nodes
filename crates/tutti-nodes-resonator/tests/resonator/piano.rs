//! The piano note: the dsp's struck string, its ports, its pitch and its idle.

use crate::support::{blocks, cents, driven, partial, ring};
use crate::tail::{Reference, assert_idle_from_storage, rate};
use tutti_dsp_waveguide as dsp;
use tutti_dsp_waveguide::{Felt, HammerControls, StrikeSpeed};
use tutti_nodes_contract::{Instance, Source, Step, assert_same_bits};
use tutti_nodes_idle::Idle;
use tutti_nodes_resonator::MAX_DECAY;
use tutti_nodes_resonator::{
    FeltExponent, FeltHysteresis, FeltStiffness, HammerMass, HighestPitch, Inharmonicity,
    LowestPitch, PianoNote, PianoNoteControls, PianoRatio, StrikePosition, StringCount,
    StringImpedance,
};
use tutti_test_support::range_contract::{RangeContract, check_range_contract};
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

fn ratio(value: f64) -> PianoRatio {
    PianoRatio::new(value).expect("a ratio")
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
    // The decay cells and the bridge's are ratios to a piano's figures at the pitch.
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
        ("decay", 0.1 / decay.get() - 1.0, |c, d| {
            c.decay.store(ratio(1.0 + d));
        }),
        ("high decay", 0.05 / high.time.get() - 1.0, |c, d| {
            c.high_decay.store(ratio(1.0 + d));
        }),
        ("position", 0.25, |c, d| {
            c.position.store(StrikePosition::new(0.12 + d).unwrap());
        }),
        ("bridge", 40.0, |c, d| c.bridge.store(ratio(1.0 + d))),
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
    let (piano_decay, piano_high) = times(220.0);
    let (decay, high) = (0.02, 0.02);
    let (node, controls) = piano(220.0, StringCount::Three);
    controls.decay.store(ratio(decay));
    controls.high_decay.store(ratio(high));
    let string = struck(
        StringCount::Three,
        &dsp::StruckControls {
            frequency: Hz::new(220.0),
            decay: dsp::StringDecay::Times {
                fundamental: Seconds::new(decay * piano_decay.get()),
                high: dsp::DecayPoint {
                    frequency: piano_high.frequency,
                    time: Seconds::new(high * piano_high.time.get()),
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
        Reference::new(
            (string, false),
            |(string, high), x| {
                if x > 0.0 && !*high {
                    string.strike(&HammerControls::DEFAULT, StrikeSpeed::new(x).unwrap());
                }
                *high = x > 0.0;
                string.tick()
            },
            |(string, _)| string.tail(Idle::FLOOR),
        ),
        1.5,
    );
}

/// A note of one string at 220 Hz that rings for `decay` seconds, `b` in its stiffness cell, and
/// its cells.
fn stiff(b: f64, decay: f64) -> (Instance<f64>, PianoNoteControls) {
    let (node, controls) = piano(220.0, StringCount::One);
    controls.inharmonicity.store(Inharmonicity::new(b).unwrap());
    let (fundamental, high) = times(220.0);
    controls.decay.store(ratio(decay / fundamental.get()));
    controls.high_decay.store(ratio(decay / high.time.get()));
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

/// A piano's figures at three keys, as measured on a Steinway model B (University of Iowa
/// Musical Instrument Samples): the key's pitch, the rates of the prompt sound and of the
/// aftersound of the fundamental in dB/s, and what the strings of the key load the bridge with,
/// their number times the wave impedance of one, in kg/s.
const KEYS: [(&str, f64, f64, f64, f64); 3] = [
    ("C2", 65.406, 3.1, 1.27, 2.0 * 3.7),
    ("C4", 261.626, 29.75, 2.05, 3.0 * 2.06),
    ("C6", 1_046.502, 18.3, 6.1, 3.0 * 1.7),
];

/// The frames of each key's part of a script: the strings damped, then struck and left to ring.
const DAMPED: usize = 9_600;
const RUNG: usize = 72_000;

/// One note of three strings in unison, struck at each of `KEYS` in turn, the pitch and each
/// key's impedance moved by their control inputs: what each strike rings, from its frame on.
/// Each key is preceded by a fifth of a second with the decay ratios taken to 0.
fn keyboard(decay: f64, bridge: f64) -> [Vec<f64>; 3] {
    let (node, controls) = PianoNote::<f64>::new(
        Hz::new(261.626),
        lowest(),
        highest(1_100.0),
        StringCount::Three,
    );
    for detune in &controls.detune {
        detune.store(Cents::new(0.0));
    }
    controls.decay.store(ratio(decay));
    controls.bridge.store(ratio(bridge));
    let impedance = controls.impedance.load().get();
    let mut script = Vec::new();
    for (_, pitch, _, _, load) in KEYS {
        let mut part = blocks(DAMPED, Source::Silence);
        part = driven(part, DECAY, Source::Constant(-decay));
        part = driven(part, HIGH_DECAY, Source::Constant(-1.0));
        part.extend(blocks(64, Source::Constant(1.0)));
        part.extend(blocks(RUNG - 64, Source::Silence));
        let octaves = Source::Constant((pitch / 261.626).log2());
        part = driven(part, PITCH, octaves);
        part = driven(part, IMPEDANCE, Source::Constant(load / 3.0 - impedance));
        script.extend(part);
    }
    let out = ring(Instance::new(node), CONTROLS, &script);
    core::array::from_fn(|i| {
        let from = i * (DAMPED + RUNG) + DAMPED;
        out[from..from + RUNG].to_vec()
    })
}

/// The control inputs `keyboard` drives.
const PITCH: usize = 0;
const IMPEDANCE: usize = 4;
const DECAY: usize = 5;
const HIGH_DECAY: usize = 6;

/// The rate in dB/s at which the partial near `near` Hz falls, from the `window` frames at `from`
/// to as many at `to`, and the frequency it is at.
fn falls(signal: &[f64], near: f64, from: usize, to: usize, window: usize) -> (f64, f64) {
    let (frequency, early) = partial(&signal[from..from + window], near);
    let (_, late) = partial(&signal[to..to + window], frequency);
    let seconds = (to - from) as f64 / rate().get();
    (20.0 * (early / late).log10() / seconds, frequency)
}

fn assert_rate(got: f64, want: f64, bound: f64, what: &str) {
    assert!(
        (got / want - 1.0).abs() <= bound,
        "{what}: {got} dB/s, want {want} dB/s"
    );
}

/// On a rigid bridge (a ratio of 0) the strings lose only their own, which is the aftersound's
/// rate at the key, and twice the decay ratio is half of it at every key.
#[test]
fn a_piano_note_rings_at_each_pitch_as_a_piano_does_there() {
    for ratio in [1.0, 0.5] {
        for ((key, pitch, _, aftersound, _), out) in KEYS.into_iter().zip(keyboard(ratio, 0.0)) {
            let (got, _) = falls(&out, pitch, 9_600, 52_800, 14_400);
            assert_rate(got, aftersound / ratio, 0.01, &format!("{key} at {ratio}"));
        }
    }
    // Twice C2's 47 s is over the longest time, `MAX_DECAY`.
    let [c2, ..] = keyboard(2.0, 0.0);
    let (got, _) = falls(&c2, KEYS[0].1, 9_600, 52_800, 14_400);
    assert_rate(got, 60.0 / MAX_DECAY.get(), 0.01, "C2 at 2");
}

/// On the piano's bridge (a ratio of 1) a unison struck together falls at the prompt sound's
/// rate at the key. The note's output holds the aftersound beside it, of the strings' motion
/// across the soundboard, so that is taken out first: of the amplitudes `y`, what
/// `y(t) - y(t + d) 10^(a d / 20)` leaves falls at the prompt rate alone, `a` being the
/// aftersound's.
#[test]
fn a_piano_notes_bridge_is_a_pianos_at_each_pitch() {
    /// The frames between two readings, and of one, at each of `KEYS`: a low key's period is
    /// long and its prompt sound slow.
    const APART: [usize; 3] = [19_200, 4_800, 4_800];
    let outs = keyboard(1.0, 1.0);
    for (((key, pitch, prompt, aftersound, _), out), apart) in KEYS.into_iter().zip(outs).zip(APART)
    {
        let seconds = apart as f64 / rate().get();
        let (frequency, _) = partial(&out[2_400..2_400 + apart], pitch);
        let y: [f64; 3] = core::array::from_fn(|k| {
            let from = 2_400 + k * apart;
            partial(&out[from..from + apart], frequency).1
        });
        let fast = |k: usize| y[k] - y[k + 1] * 10f64.powf(aftersound * seconds / 20.0);
        let got = 20.0 * (fast(0) / fast(1)).log10() / seconds;
        assert_rate(got, prompt, 0.02, key);
    }
}

/// At 4 kHz a piano's loss is the fundamental's and `b3 (w^2 - w0^2)` above it, with `b3 = b2 /
/// c^2` of the strings of J. Bensa et al. (JASA 114, 2003, Table I), at C4 and, between their C4
/// and C7 in the logarithm, at C6.
#[test]
fn a_piano_notes_high_decay_is_a_pianos_at_each_pitch() {
    let b3 = |b2: f64, c: f64| b2 / (c * c);
    let [c4, c7] = [b3(2.7e-4, 329.6), b3(2.1e-3, 418.6)];
    let c6 = c4 * (c7 / c4).powf(2.0 / 3.0);
    let out = keyboard(1.0, 0.0);
    for (at, b3, n) in [(1, c4, 14.0), (2, c6, 4.0)] {
        let (key, pitch, _, aftersound, _) = KEYS[at];
        // A stiff string's partial, at the default middle C's inharmonicity.
        let b = dsp::StruckControls::DEFAULT.inharmonicity.get();
        let near = n * pitch * ((1.0 + b * n * n) / (1.0 + b)).sqrt();
        let (got, frequency) = falls(&out[at], near, 2_400, 12_000, 4_800);
        let square = |f: f64| (core::f64::consts::TAU * f).powi(2);
        let want = aftersound + 20.0 / 10f64.ln() * b3 * (square(frequency) - square(pitch));
        assert_rate(got, want, 0.01, key);
    }
}

/// The figures follow the pitch of a string that rings: a C4 moved to C6 half a second after its
/// strike falls at C6's rate from there.
#[test]
fn a_ringing_piano_note_takes_the_decay_of_the_pitch_it_is_moved_to() {
    let (node, controls) = PianoNote::<f64>::new(
        Hz::new(261.626),
        lowest(),
        highest(1_100.0),
        StringCount::Three,
    );
    for detune in &controls.detune {
        detune.store(Cents::new(0.0));
    }
    controls.bridge.store(ratio(0.0));
    let mut script = blocks(24_000, Source::Impulse(0));
    let octaves = Source::Constant((1_046.502_f64 / 261.626).log2());
    script.extend(driven(blocks(72_000, Source::Silence), PITCH, octaves));
    let out = ring(Instance::new(node), CONTROLS, &script);
    let (got, _) = falls(&out, 1_046.502, 33_600, 76_800, 14_400);
    assert_rate(got, KEYS[2].3, 0.01, "C6 after C4");
}

#[test]
fn a_piano_ratio_is_finite_and_not_negative() {
    check_range_contract(&RangeContract {
        new: PianoRatio::new,
        get: PianoRatio::get,
        valid: &[0.0, 1.0, 1e9],
        invalid: &[-1e-9, f64::NAN, f64::INFINITY],
    });
    assert_eq!(PianoRatio::default(), PianoRatio::PIANO);
}
