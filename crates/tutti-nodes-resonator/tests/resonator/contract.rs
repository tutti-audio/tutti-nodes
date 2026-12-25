//! The checks every node passes, the idle report and the writes that wake a skipped node.

use crate::modal::modes;
use crate::support::bowed_wide;
use crate::wind::{brass, reed};
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::{
    CellWrite, Instance, Shape, SkipWrite, Source, Step, every_cell_wakes, f32_agrees_with_f64,
    first_call_equals_silence_before, idle_is_honest, non_finite_input_does_not_latch,
    output_does_not_depend_on_the_cut, process_does_not_allocate, render_honouring_idle,
    sound_between_silences, write_while_skipped_is_heard, writes_every_output_sample,
};
use tutti_nodes_resonator::{
    ApexRatio, BowedString, BowedStringControls, BrassControls, Clarinet, ClarinetControls,
    DoubleReedControls, Flute, FluteControls, FormantFilter, FormantFilterControls, Harmonic,
    JetOffset, JetRatio, LipDamping, ModalResonator, ModalResonatorControls, PickComb,
    PickCombControls, PluckedString, PluckedStringControls, PressureRecovery, RadiationLoss,
    ReedAperture, ReflectionPole, Voice, Vowel, WaveguideString, WaveguideStringControls,
};
use tutti_nodes_resonator::{
    FeltExponent, FeltHysteresis, FeltStiffness, HammerMass, HighestPitch, Inharmonicity,
    LowestPitch, PianoNote, PianoNoteControls, PianoRatio, StrikePosition, StringCount,
    StringImpedance,
};
use tutti_units::{Amplitude, Bipolar, Cents, Hz, Mix, Normalized, Seconds};

const fn shape(controls: usize) -> Shape {
    Shape {
        signals: 1,
        controls,
    }
}

fn unit(x: f64) -> Normalized {
    Normalized::new(x).unwrap()
}

/// The checks that any node passes, whatever it rings like.
fn passes(shape: Shape, make32: impl Fn() -> Instance<f32>, make64: impl Fn() -> Instance<f64>) {
    let config = RenderConfig::default();
    writes_every_output_sample(&make32, shape, config);
    non_finite_input_does_not_latch(&make32, shape, config);
    output_does_not_depend_on_the_cut(&make32, shape, config);
    output_does_not_depend_on_the_cut(&make64, shape, config);
    process_does_not_allocate(&make32, shape, config);
    first_call_equals_silence_before(&make64, shape, config, 1_003);
}

/// Sound between two silences long enough for a short ring, honouring the reports and dropping
/// them, with the blocks skipped.
fn rests(shape: Shape, make: impl Fn() -> Instance<f64>) {
    rests_within(200, shape, make);
}

/// [`rests`] with `silent` blocks of silence around the sound.
fn rests_within(silent: usize, shape: Shape, make: impl Fn() -> Instance<f64>) {
    let summary = idle_is_honest(
        make,
        shape,
        RenderConfig::default(),
        &sound_between_silences(64, silent),
    );
    assert!(summary.skipped > 100, "skipped {} blocks", summary.skipped);
}

fn modal<F: Float>() -> (ModalResonator<F>, ModalResonatorControls) {
    let (node, controls) = ModalResonator::new(ChannelMap::MONO, modes());
    controls.decay.store(Seconds::new(0.02));
    (node, controls)
}

fn formant<F: Float>() -> (FormantFilter<F>, FormantFilterControls) {
    FormantFilter::new(ChannelMap::STEREO, Voice::Tenor, Vowel::E)
}

fn pick<F: Float>() -> (PickComb<F>, PickCombControls) {
    PickComb::new(unit(0.2), Hz::new(220.0))
}

fn muted_pluck<F: Float>() -> PluckedString<F> {
    pluck().0.with_high_decay(Seconds::new(0.01)).0
}

fn muted_waveguide<F: Float>() -> WaveguideString<F> {
    waveguide().0.with_high_decay(Seconds::new(0.01)).0
}

fn pluck<F: Float>() -> (PluckedString<F>, PluckedStringControls) {
    PluckedString::new(Hz::new(220.0), Seconds::new(0.02))
}

fn waveguide<F: Float>() -> (WaveguideString<F>, WaveguideStringControls) {
    WaveguideString::new(Hz::new(220.0), Seconds::new(0.02))
}

fn bowed<F: Float>() -> (BowedString<F>, BowedStringControls) {
    let (node, controls) = bowed_wide(220.0);
    controls.decay.store(Seconds::new(0.02));
    (node, controls)
}

fn clarinet<F: Float>() -> (Clarinet<F>, ClarinetControls) {
    Clarinet::new(Hz::new(220.0))
}

fn flute<F: Float>() -> (Flute<F>, FluteControls) {
    Flute::new(Hz::new(880.0))
}

#[test]
fn the_modal_resonator_passes_the_checks() {
    passes(
        shape(2),
        || Instance::new(modal::<f32>().0),
        || Instance::new(modal::<f64>().0),
    );
    rests(shape(2), || Instance::new(modal::<f64>().0));
    f32_agrees_with_f64(
        || Instance::new(modal::<f32>().0),
        || Instance::new(modal::<f64>().0),
        shape(2),
        RenderConfig::default(),
        1e-4,
    );
}

#[test]
fn the_formant_filter_passes_the_checks() {
    passes(
        shape(1),
        || Instance::new(formant::<f32>().0),
        || Instance::new(formant::<f64>().0),
    );
    rests(shape(1), || Instance::new(formant::<f64>().0));
}

#[test]
fn the_pick_comb_passes_the_checks() {
    passes(
        shape(2),
        || Instance::new(pick::<f32>().0),
        || Instance::new(pick::<f64>().0),
    );
    rests(shape(2), || Instance::new(pick::<f64>().0));
}

#[test]
fn the_plucked_string_passes_the_checks() {
    passes(
        shape(2),
        || Instance::new(pluck::<f32>().0),
        || Instance::new(pluck::<f64>().0),
    );
    rests(shape(2), || Instance::new(pluck::<f64>().0));
}

#[test]
fn the_strings_with_a_high_decay_cell_pass_the_checks() {
    passes(
        shape(3),
        || Instance::new(muted_pluck::<f32>()),
        || Instance::new(muted_pluck::<f64>()),
    );
    rests(shape(3), || Instance::new(muted_pluck::<f64>()));
    passes(
        shape(5),
        || Instance::new(muted_waveguide::<f32>()),
        || Instance::new(muted_waveguide::<f64>()),
    );
    rests(shape(5), || Instance::new(muted_waveguide::<f64>()));
}

#[test]
fn a_high_decay_cell_wakes_its_string() {
    wakes(shape(3), 0, || {
        let (node, controls) = pluck::<f64>();
        let (node, high) = node.with_high_decay(Seconds::new(0.01));
        let writes = vec![
            frequency_write("frequency", controls.frequency, 300.0),
            seconds("decay", controls.decay, 0.01),
            seconds("high decay", high, 0.001),
        ];
        (Instance::new(node), writes)
    });
    wakes(shape(5), 0, || {
        let (node, controls) = waveguide::<f64>();
        let (node, high) = node.with_high_decay(Seconds::new(0.01));
        let writes = vec![
            frequency_write("frequency", controls.frequency, 300.0),
            seconds("decay", controls.decay, 0.01),
            level("excitation", controls.excitation, 0.4),
            level("pickup", controls.pickup, 0.3),
            seconds("high decay", high, 0.001),
        ];
        (Instance::new(node), writes)
    });
}

#[test]
fn the_waveguide_string_passes_the_checks() {
    passes(
        shape(4),
        || Instance::new(waveguide::<f32>().0),
        || Instance::new(waveguide::<f64>().0),
    );
    rests(shape(4), || Instance::new(waveguide::<f64>().0));
}

#[test]
fn the_bowed_string_passes_the_checks() {
    passes(
        shape(5),
        || Instance::new(bowed::<f32>().0),
        || Instance::new(bowed::<f64>().0),
    );
    // Its DC blocker rings some 400 blocks after the string is silent.
    rests_within(800, shape(5), || Instance::new(bowed::<f64>().0));
}

#[test]
fn the_clarinet_passes_the_checks() {
    passes(
        shape(3),
        || Instance::new(clarinet::<f32>().0),
        || Instance::new(clarinet::<f64>().0),
    );
    rests_within(BORE_SILENT, shape(3), || Instance::new(clarinet::<f64>().0));
}

#[test]
fn the_flute_passes_the_checks() {
    passes(
        shape(4),
        || Instance::new(flute::<f32>().0),
        || Instance::new(flute::<f64>().0),
    );
    rests_within(BORE_SILENT, shape(4), || Instance::new(flute::<f64>().0));
}

#[test]
fn the_brass_instrument_passes_the_checks() {
    passes(
        shape(4),
        || Instance::new(brass::<f32>(466.0, 1_200.0).0),
        || Instance::new(brass::<f64>(466.0, 1_200.0).0),
    );
    // A bore on 233 Hz, which rings out within the silence.
    rests_within(BORE_SILENT, shape(4), || {
        Instance::new(brass::<f64>(932.0, 1_200.0).0)
    });
}

#[test]
fn the_double_reed_passes_the_checks() {
    passes(
        shape(5),
        || Instance::new(reed::<f32>(880.0).0),
        || Instance::new(reed::<f64>(880.0).0),
    );
    rests_within(BORE_SILENT, shape(5), || {
        Instance::new(reed::<f64>(880.0).0)
    });
}

fn ratio(value: f64) -> PianoRatio {
    PianoRatio::new(value).unwrap()
}

/// A note whose strings ring for a few hundredths of a second.
fn piano<F: Float>() -> (PianoNote<F>, PianoNoteControls) {
    let lowest = LowestPitch::new(Hz::new(55.0)).unwrap();
    let highest = HighestPitch::new(Hz::new(1_000.0)).unwrap();
    let (node, controls) = PianoNote::new(Hz::new(220.0), lowest, highest, StringCount::Three);
    // 0.02 s at the fundamental and at 4 kHz, where a piano's A at 220 Hz has some 24 and 12.
    controls.decay.store(ratio(1e-3));
    controls.high_decay.store(ratio(2e-3));
    (node, controls)
}

#[test]
fn the_piano_note_passes_the_checks() {
    passes(
        shape(14),
        || Instance::new(piano::<f32>().0),
        || Instance::new(piano::<f64>().0),
    );
    rests(shape(14), || Instance::new(piano::<f64>().0));
}

#[test]
fn every_cell_of_the_piano_note_wakes_it() {
    // The inharmonicity has no control input.
    wakes(shape(14), 1, || {
        let (node, controls) = piano::<f64>();
        let PianoNoteControls {
            pitch,
            detune: [first, second, third],
            impedance,
            decay,
            high_decay,
            position,
            bridge,
            mass,
            stiffness,
            exponent,
            hysteresis,
            relaxation,
            inharmonicity,
        } = controls;
        let writes = vec![
            frequency_write("pitch", pitch, 330.0),
            CellWrite::new("first detune", move || first.store(Cents::new(9.0))),
            CellWrite::new("second detune", move || second.store(Cents::new(-9.0))),
            CellWrite::new("third detune", move || third.store(Cents::new(5.0))),
            CellWrite::new("impedance", move || {
                impedance.store(StringImpedance::new(4.0).unwrap());
            }),
            CellWrite::new("decay", move || decay.store(ratio(4e-4))),
            CellWrite::new("high decay", move || high_decay.store(ratio(4e-4))),
            CellWrite::new("position", move || {
                position.store(StrikePosition::new(0.3).unwrap());
            }),
            CellWrite::new("bridge", move || {
                bridge.store(ratio(50.0));
            }),
            CellWrite::new("mass", move || mass.store(HammerMass::new(4e-3).unwrap())),
            CellWrite::new("stiffness", move || {
                stiffness.store(FeltStiffness::new(3e9).unwrap());
            }),
            CellWrite::new("exponent", move || {
                exponent.store(FeltExponent::new(3.0).unwrap());
            }),
            CellWrite::new("hysteresis", move || {
                hysteresis.store(FeltHysteresis::new(0.4).unwrap());
            }),
            CellWrite::new("relaxation", move || relaxation.store(Seconds::new(3e-4))),
            CellWrite::new("inharmonicity", move || {
                inharmonicity.store(Inharmonicity::new(0.02).unwrap());
            }),
        ];
        (Instance::new(node), writes)
    });
}

/// The silent blocks of the skip-write scripts, far past every ring here.
const SILENT: usize = 320;

/// The silent blocks after which an `f64` clarinet's bore is exactly at rest: it takes some 1500,
/// and its tail is far longer.
const BORE_SILENT: usize = 2_000;

fn wakes(shape: Shape, settings: usize, make: impl FnMut() -> (Instance<f64>, Vec<CellWrite>)) {
    wakes_after(SILENT, shape, settings, make);
}

/// [`wakes`] with `silent` blocks of silence before the sound.
fn wakes_after(
    silent: usize,
    shape: Shape,
    settings: usize,
    make: impl FnMut() -> (Instance<f64>, Vec<CellWrite>),
) {
    every_cell_wakes(
        make,
        shape,
        settings,
        RenderConfig::default(),
        SkipWrite::new(silent),
        // The idle floor, -120 dB: the reference reads every input and never rests, so it keeps a
        // residue where the node skipped has cleared its state.
        1e-6,
    );
}

fn frequency_write(name: &'static str, cell: tutti_param::Param<Hz>, to: f64) -> CellWrite {
    CellWrite::new(name, move || cell.store(Hz::new(to)))
}

fn seconds(name: &'static str, cell: tutti_param::Param<Seconds>, to: f64) -> CellWrite {
    CellWrite::new(name, move || cell.store(Seconds::new(to)))
}

fn level(name: &'static str, cell: tutti_param::Param<Normalized>, to: f64) -> CellWrite {
    CellWrite::new(name, move || cell.store(unit(to)))
}

#[test]
fn every_cell_of_the_modal_and_formant_resonators_wakes_them() {
    wakes(shape(2), 0, || {
        let (node, controls) = modal::<f64>();
        let ModalResonatorControls { frequency, decay } = controls;
        let writes = vec![
            frequency_write("frequency", frequency, 600.0),
            seconds("decay", decay, 0.01),
        ];
        (Instance::new(node), writes)
    });
    wakes(shape(1), 3, || {
        let (node, controls) = formant::<f64>();
        let FormantFilterControls {
            voice,
            vowel,
            toward,
            mix,
        } = controls;
        let writes = vec![
            CellWrite::new("mix", move || mix.store(Mix::new(0.5).unwrap())),
            CellWrite::new("voice", move || voice.store(Voice::Soprano)),
            CellWrite::new("vowel", move || vowel.store(Vowel::U)),
            CellWrite::new("toward", move || toward.store(Vowel::I)),
        ];
        (Instance::new(node), writes)
    });
}

#[test]
fn every_cell_of_the_clarinet_wakes_it() {
    wakes_after(BORE_SILENT, shape(3), 0, || {
        let (node, controls) = clarinet::<f64>();
        let ClarinetControls {
            frequency,
            closure,
            reflection,
        } = controls;
        let pole = |name, cell: tutti_param::Param<Bipolar>, to| {
            CellWrite::new(name, move || cell.store(Bipolar::clamped(to)))
        };
        let writes = vec![
            frequency_write("frequency", frequency, 300.0),
            pole("closure", closure, 0.2),
            pole("reflection", reflection, -0.3),
        ];
        (Instance::new(node), writes)
    });
}

#[test]
fn every_cell_of_the_flute_wakes_it() {
    wakes_after(BORE_SILENT, shape(4), 0, || {
        let (node, controls) = flute::<f64>();
        let FluteControls {
            frequency,
            jet,
            offset,
            noise,
        } = controls;
        let writes = vec![
            frequency_write("frequency", frequency, 600.0),
            CellWrite::new("jet", move || jet.store(JetRatio::new(0.125).unwrap())),
            CellWrite::new("offset", move || offset.store(JetOffset::new(0.5).unwrap())),
            level("noise", noise, 0.2),
        ];
        (Instance::new(node), writes)
    });
}

#[test]
fn every_cell_of_the_brass_instrument_wakes_it() {
    wakes_after(BORE_SILENT, shape(4), 1, || {
        // A bore on 233 Hz, which rings out within the silence.
        let (node, controls) = brass::<f64>(932.0, 1_200.0);
        let BrassControls {
            pitch,
            harmonic,
            lip_offset,
            damping,
            reflection,
        } = controls;
        let writes = vec![
            frequency_write("pitch", pitch, 587.0),
            CellWrite::new("harmonic", move || {
                harmonic.store(Harmonic::new(3).unwrap());
            }),
            CellWrite::new("lip offset", move || {
                lip_offset.store(Cents::new(40.0));
            }),
            CellWrite::new("damping", move || {
                damping.store(LipDamping::new(0.1).unwrap());
            }),
            CellWrite::new("reflection", move || {
                reflection.store(ReflectionPole::new(-0.3).unwrap());
            }),
        ];
        (Instance::new(node), writes)
    });
}

#[test]
fn every_cell_of_the_double_reed_wakes_it() {
    wakes_after(BORE_SILENT, shape(5), 0, || {
        let (node, controls) = reed::<f64>(880.0);
        let DoubleReedControls {
            frequency,
            aperture,
            recovery,
            apex,
            loss,
        } = controls;
        let writes = vec![
            frequency_write("frequency", frequency, 600.0),
            CellWrite::new("aperture", move || {
                aperture.store(ReedAperture::new(0.2).unwrap());
            }),
            CellWrite::new("recovery", move || {
                recovery.store(PressureRecovery::new(0.0).unwrap());
            }),
            CellWrite::new("apex", move || apex.store(ApexRatio::new(0.4).unwrap())),
            CellWrite::new("loss", move || {
                loss.store(RadiationLoss::new(0.05).unwrap())
            }),
        ];
        (Instance::new(node), writes)
    });
}

#[test]
fn every_cell_of_the_pick_comb_and_the_strings_wakes_them() {
    wakes(shape(2), 0, || {
        let (node, controls) = pick::<f64>();
        let PickCombControls {
            frequency,
            position,
        } = controls;
        let writes = vec![
            frequency_write("frequency", frequency, 300.0),
            level("position", position, 0.4),
        ];
        (Instance::new(node), writes)
    });
    wakes(shape(2), 0, || {
        let (node, controls) = pluck::<f64>();
        let PluckedStringControls { frequency, decay } = controls;
        let writes = vec![
            frequency_write("frequency", frequency, 300.0),
            seconds("decay", decay, 0.01),
        ];
        (Instance::new(node), writes)
    });
    wakes(shape(4), 0, || {
        let (node, controls) = waveguide::<f64>();
        let WaveguideStringControls {
            frequency,
            decay,
            excitation,
            pickup,
        } = controls;
        let writes = vec![
            frequency_write("frequency", frequency, 300.0),
            seconds("decay", decay, 0.01),
            level("excitation", excitation, 0.4),
            level("pickup", pickup, 0.3),
        ];
        (Instance::new(node), writes)
    });
    // A bowed string's DC blocker rings some 400 blocks after the string is silent.
    wakes_after(800, shape(5), 0, || {
        let (node, controls) = bowed::<f64>();
        let BowedStringControls {
            frequency,
            decay,
            bow,
            force,
            capture,
        } = controls;
        let writes = vec![
            frequency_write("frequency", frequency, 300.0),
            seconds("decay", decay, 0.01),
            level("bow", bow, 0.6),
            level("force", force, 0.6),
            CellWrite::new("capture", move || capture.store(Amplitude::clamped(0.2))),
        ];
        (Instance::new(node), writes)
    });
}

/// A write at frame 0, before a node first called past it, is taken at once: nothing ramps or
/// glides from what the node was prepared with.
fn takes_at_once<W: FnOnce() + 'static>(
    shape: Shape,
    mut make: impl FnMut() -> (Instance<f64>, W),
) {
    first_call_equals_silence_before(
        || {
            let (instance, write) = make();
            instance.with_tweak_at(0, write)
        },
        shape,
        RenderConfig::default(),
        1_003,
    );
}

#[test]
fn a_node_of_this_crate_first_called_late_takes_its_cells_at_once() {
    takes_at_once(shape(2), || {
        let (node, controls) = modal::<f64>();
        (Instance::new(node), move || {
            controls.frequency.store(Hz::new(900.0));
        })
    });
    takes_at_once(shape(1), || {
        let (node, controls) = formant::<f64>();
        (Instance::new(node), move || controls.vowel.store(Vowel::U))
    });
    takes_at_once(shape(2), || {
        let (node, controls) = pluck::<f64>();
        (Instance::new(node), move || {
            controls.frequency.store(Hz::new(523.0));
        })
    });
    takes_at_once(shape(4), || {
        let (node, controls) = flute::<f64>();
        (Instance::new(node), move || {
            controls.frequency.store(Hz::new(523.0));
        })
    });
    takes_at_once(shape(4), || {
        let (node, controls) = brass::<f64>(466.0, 1_200.0);
        (Instance::new(node), move || {
            controls.pitch.store(Hz::new(349.5));
        })
    });
    takes_at_once(shape(5), || {
        let (node, controls) = reed::<f64>(880.0);
        (Instance::new(node), move || {
            controls.frequency.store(Hz::new(523.0));
        })
    });
    takes_at_once(shape(4), || {
        let (node, controls) = waveguide::<f64>();
        (Instance::new(node), move || {
            controls.frequency.store(Hz::new(523.0));
        })
    });
}

#[test]
fn a_driven_control_input_keeps_a_silent_resonator_awake() {
    let shape = shape(2);
    let script = vec![Step::new(64, Source::Silence, Source::Constant(0.1)); 8];
    let report = render_honouring_idle(
        Instance::new(pluck::<f64>().0),
        shape,
        RenderConfig::default(),
        &script,
    );
    assert_eq!((report.reported, report.skipped), (0, 0));
}

#[test]
fn a_pick_combs_delayed_pulse_is_heard_before_it_reports_idle() {
    // A period of 218 frames, all of it: the pulse at frame 60 comes back inverted at 278, after
    // three silent blocks.
    let mut script = vec![Step::new(64, Source::Impulse(60), Source::Silence)];
    script.extend(vec![Step::new(64, Source::Silence, Source::Silence); 8]);
    let out = render_honouring_idle(
        Instance::new(PickComb::<f64>::new(unit(1.0), Hz::new(220.0)).0),
        shape(2),
        RenderConfig::default(),
        &script,
    );
    assert_eq!(out.blocks[4][22], -1.0);
    assert!(out.skipped > 0, "never skipped");
}

#[test]
fn a_pitch_written_to_a_resting_string_has_arrived_when_it_is_next_struck() {
    // Blocks of 4 frames, so a string is skipped again with its glide of 16 frames unfinished, and
    // 200 blocks of sound, so the pitch it then has comes round its loop.
    let script = SkipWrite {
        block: 4,
        after: 200,
        ..SkipWrite::new(900)
    };
    let write = |cell: tutti_param::Param<Hz>| move || cell.store(Hz::new(300.0));
    let heard = |script, controls, make: &dyn Fn() -> (Instance<f64>, tutti_param::Param<Hz>)| {
        write_while_skipped_is_heard(
            || {
                let (instance, cell) = make();
                (instance, write(cell))
            },
            shape(controls),
            RenderConfig::default(),
            script,
            1e-6,
        );
    };
    heard(script, 2, &|| {
        let (node, controls) = pluck::<f64>();
        (Instance::new(node), controls.frequency)
    });
    heard(script, 4, &|| {
        let (node, controls) = waveguide::<f64>();
        (Instance::new(node), controls.frequency)
    });
    // 900 blocks of 4 frames are short of a bowed string's tail, so this one is first bowed after
    // the silence: a velocity of 0 before it and of 1 from its first frame.
    let bow = SkipWrite {
        signal: Source::Step(script.resume_frame()),
        ..script
    };
    heard(bow, 5, &|| {
        let (node, controls) = bowed::<f64>();
        (Instance::new(node), controls.frequency)
    });
}
