//! The checks every node passes, for every wave at both widths.

use crate::support::{SHAPE, WAVES, oscillator, table};
use tutti_buffers::Float;
use tutti_graph_contract::{
    InputBlock, Instance, Shape, Source, f32_agrees_with_f64, first_call_equals_silence_before,
    idle_is_honest, non_finite_input_does_not_latch, output_does_not_depend_on_the_cut,
    process_does_not_allocate, silent_control_equals_knob, writes_every_output_sample,
};
use tutti_graph_node::RenderConfig;
use tutti_nodes_oscillator::{
    Chaos, ChaosSystem, LogisticRate, MinBlepWave, Noise, NoiseColour, Oscillator, OscillatorWave,
    PulseOscillator, SyncedOscillator, Wavetable, WavetableOscillator,
};
use tutti_units::{Amplitude, Hz, Normalized};

/// An oscillator whose frequency and amplitude move to a new value before every block.
fn moving<F: Float>(wave: OscillatorWave) -> Instance<F> {
    let (node, controls) = oscillator::<F>(wave, 440.0, 0.5);
    Instance::new(node).with_tweak(move |block| {
        controls
            .frequency
            .store(Hz::new(100.0 * (1 + block % 9) as f64));
        controls
            .amplitude
            .store(Amplitude::new(0.25 * (1 + block % 4) as f64).unwrap());
    })
}

fn every_check<F: Float>() {
    let config = RenderConfig::default();
    for wave in WAVES {
        let make = || moving::<F>(wave);
        writes_every_output_sample(make, SHAPE, config).unwrap();
        non_finite_input_does_not_latch(make, SHAPE, config).unwrap();
        silent_control_equals_knob(make, SHAPE, config).unwrap();
        output_does_not_depend_on_the_cut(make, SHAPE, config).unwrap();
        process_does_not_allocate(make, SHAPE, config).unwrap();
    }
}

#[test]
fn every_wave_passes_the_checks_at_f32() {
    every_check::<f32>();
}

#[test]
fn every_wave_passes_the_checks_at_f64() {
    every_check::<f64>();
}

/// The bound on the difference of the f32 and f64 output of a sine or a triangle of amplitude at
/// most 1 while its cells move: a few units in the last place of an f32 at the phase it has run to.
/// A saw or a square has an edge that may fall one frame apart in the two widths, so they are not
/// compared.
const WIDTH_BOUND: f64 = 1e-4;

#[test]
fn the_two_widths_play_the_same_sine_and_triangle() {
    let config = RenderConfig::default();
    for wave in [OscillatorWave::Sine, OscillatorWave::Triangle] {
        f32_agrees_with_f64(
            || moving::<f32>(wave),
            || moving::<f64>(wave),
            SHAPE,
            config,
            None,
            WIDTH_BOUND,
        )
        .unwrap();
    }
}

/// A pulse whose frequency, amplitude and width move before every block.
fn moving_pulse<F: Float>() -> Instance<F> {
    let (node, controls) = PulseOscillator::<F>::new(
        Hz::new(440.0),
        Amplitude::new(0.5).unwrap(),
        Normalized::clamped(0.5),
    );
    Instance::new(node).with_tweak(move |block| {
        controls
            .frequency
            .store(Hz::new(100.0 * (1 + block % 9) as f64));
        controls
            .width
            .store(Normalized::clamped(0.1 * (1 + block % 9) as f64));
    })
}

/// A synced oscillator, of either correction, whose frequencies move before every block.
fn moving_synced<F: Float>(minblep: bool) -> Instance<F> {
    let amplitude = Amplitude::new(0.5).unwrap();
    let (master, slave) = (Hz::new(220.0), Hz::new(550.0));
    let (node, controls) = if minblep {
        let (node, controls) = SyncedOscillator::<F>::with_min_blep(
            MinBlepWave::Saw,
            table(),
            master,
            slave,
            amplitude,
        );
        (Instance::new(node), controls)
    } else {
        let (node, controls) =
            SyncedOscillator::<F>::new(OscillatorWave::Triangle, master, slave, amplitude);
        (Instance::new(node), controls)
    };
    node.with_tweak(move |block| {
        controls
            .master
            .store(Hz::new(100.0 * (1 + block % 9) as f64));
        controls
            .slave
            .store(Hz::new(170.0 * (1 + block % 7) as f64));
    })
}

fn every_check_of<F: Float>(mut make: impl FnMut() -> Instance<F>) {
    let shape = Shape::new(0, 3);
    let config = RenderConfig::default();
    writes_every_output_sample(&mut make, shape, config).unwrap();
    non_finite_input_does_not_latch(&mut make, shape, config).unwrap();
    silent_control_equals_knob(&mut make, shape, config).unwrap();
    output_does_not_depend_on_the_cut(&mut make, shape, config).unwrap();
    process_does_not_allocate(&mut make, shape, config).unwrap();
}

#[test]
fn the_pulse_passes_the_checks() {
    every_check_of(moving_pulse::<f32>);
    every_check_of(moving_pulse::<f64>);
}

#[test]
fn the_synced_oscillators_pass_the_checks() {
    for minblep in [false, true] {
        every_check_of(|| moving_synced::<f32>(minblep));
        every_check_of(|| moving_synced::<f64>(minblep));
    }
}

#[test]
#[should_panic(expected = "first called at frame 1003")]
fn a_pulse_starts_its_phase_at_its_first_call() {
    first_call_equals_silence_before(
        moving_pulse::<f64>,
        Shape::new(0, 3),
        RenderConfig::default(),
        tutti_units::Frame::new(1_003),
    )
    .unwrap();
}

#[test]
#[should_panic(expected = "first called at frame 1003")]
fn a_synced_oscillator_starts_its_phases_at_its_first_call() {
    first_call_equals_silence_before(
        || moving_synced::<f64>(false),
        Shape::new(0, 3),
        RenderConfig::default(),
        tutti_units::Frame::new(1_003),
    )
    .unwrap();
}

#[test]
fn a_sounding_oscillator_is_never_skipped_whatever_its_control_inputs_do() {
    let step = |control| InputBlock::new(64, Source::Silence, control);
    let mut script = vec![step(Source::Silence); 30];
    script.extend(vec![step(Source::Noise(0.2)); 10]);
    script.extend(vec![step(Source::Silence); 30]);
    for wave in WAVES {
        let summary = idle_is_honest(
            || moving::<f32>(wave),
            SHAPE,
            RenderConfig::default(),
            &script,
        )
        .unwrap();
        assert_eq!(summary.skipped, 0, "{wave:?}");
    }
}

// The generators of this crate are exempt from `first_call_equals_silence_before`: what they play
// depends on when they were added. An oscillator's phase starts at 0 at its first call and counts
// the frames it has sounded (at an amplitude of zero it stays), and a noise or chaos stream starts
// when the node is prepared and moves only as it is played. None of them reads a frame of the
// graph, so each must fail the check, with its text.

#[test]
#[should_panic(expected = "first called at frame 1003")]
fn an_oscillator_starts_its_phase_at_its_first_call() {
    first_call_equals_silence_before(
        || Instance::new(oscillator::<f64>(OscillatorWave::Sine, 440.0, 0.5).0),
        SHAPE,
        RenderConfig::default(),
        tutti_units::Frame::new(1_003),
    )
    .unwrap();
}

#[test]
#[should_panic(expected = "first called at frame 1003")]
fn a_minblep_oscillator_starts_its_phase_at_its_first_call() {
    first_call_equals_silence_before(
        || {
            let (node, _) = Oscillator::<f64>::with_min_blep(
                MinBlepWave::Saw,
                table(),
                Hz::new(440.0),
                Amplitude::new(0.5).unwrap(),
            );
            Instance::new(node)
        },
        SHAPE,
        RenderConfig::default(),
        tutti_units::Frame::new(1_003),
    )
    .unwrap();
}

#[test]
#[should_panic(expected = "first called at frame 1003")]
fn a_wavetable_oscillator_starts_its_phase_at_its_first_call() {
    first_call_equals_silence_before(
        || {
            let cycle: Vec<f64> = (0..64)
                .map(|i| (std::f64::consts::TAU * f64::from(i) / 64.0).sin())
                .collect();
            let table = std::sync::Arc::new(Wavetable::new(&[&cycle]).unwrap());
            let (node, _) = WavetableOscillator::new(
                table,
                Hz::new(440.0),
                Amplitude::new(0.5).unwrap(),
                Normalized::MIN,
            );
            Instance::new(node)
        },
        Shape::new(0, 3),
        RenderConfig::default(),
        tutti_units::Frame::new(1_003),
    )
    .unwrap();
}

#[test]
#[should_panic(expected = "first called at frame 1003")]
fn a_noise_starts_its_stream_when_it_is_added() {
    first_call_equals_silence_before(
        || Instance::new(Noise::<f64>::new(NoiseColour::Pink, 7, Amplitude::new(0.5).unwrap()).0),
        Shape::new(0, 1),
        RenderConfig::default(),
        tutti_units::Frame::new(1_003),
    )
    .unwrap();
}

#[test]
#[should_panic(expected = "first called at frame 1003")]
fn a_chaos_starts_its_orbit_when_it_is_added() {
    first_call_equals_silence_before(
        || {
            let system = ChaosSystem::logistic(LogisticRate::new(3.9).unwrap());
            Instance::new(
                Chaos::<f64>::new(system, Amplitude::new(0.5).unwrap())
                    .unwrap()
                    .0,
            )
        },
        Shape::new(0, 2),
        RenderConfig::default(),
        tutti_units::Frame::new(1_003),
    )
    .unwrap();
}
