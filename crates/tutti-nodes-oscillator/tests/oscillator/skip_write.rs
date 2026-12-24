//! A source at an amplitude of zero is skipped, a write to any of its cells wakes it, and it plays
//! as the same source called all along does, bit for bit.

use crate::support::table;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{
    CellWrite, Instance, Shape, SkipWrite, every_cell_wakes, write_while_skipped_is_heard,
};
use tutti_nodes_oscillator::{
    Chaos, ChaosCoefficients, ChaosControls, ChaosSystem, LogisticRate, MinBlepOscillator,
    MinBlepSynced, MinBlepWave, Noise, NoiseColour, NoiseControls, Oscillator, OscillatorControls,
    OscillatorWave, PulseControls, PulseOscillator, SyncedControls, SyncedOscillator, Wavetable,
    WavetableControls, WavetableOscillator,
};
use tutti_param::{Param, ParamValue};
use tutti_units::{Amplitude, Hz, Normalized};

/// The blocks of silence, more than the longest lead of a write.
const SILENT: usize = 300;

/// The script: a source's phase or stream stands while its amplitude input is marked silent, so the
/// node compared with has it marked too.
const fn script() -> SkipWrite {
    SkipWrite::new(SILENT).with_marked_reference()
}

fn cell_write<T: ParamValue + 'static>(name: &'static str, cell: Param<T>, value: T) -> CellWrite {
    CellWrite::new(name, move || cell.store(value))
}

fn full_amplitude() -> Amplitude {
    Amplitude::new(1.0).unwrap()
}

/// The source `make` gives, at an amplitude of zero, hears `write` made while it is skipped, and
/// each of the writes of its cells wakes it.
fn wakes<N: Node<f64> + 'static, C>(
    controls: usize,
    mut make: impl FnMut() -> (N, C),
    write: fn(C),
    writes: fn(C) -> Vec<CellWrite>,
) where
    C: 'static,
{
    let shape = Shape {
        signals: 0,
        controls,
    };
    let config = RenderConfig::default();
    write_while_skipped_is_heard(
        || {
            let (node, cells) = make();
            (Instance::new(node), move || write(cells))
        },
        shape,
        config,
        script(),
        0.0,
    );
    every_cell_wakes(
        || {
            let (node, cells) = make();
            (Instance::new(node), writes(cells))
        },
        shape,
        0,
        config,
        script(),
        0.0,
    );
}

fn oscillator_writes(controls: OscillatorControls) -> Vec<CellWrite> {
    let OscillatorControls {
        frequency,
        amplitude,
    } = controls;
    vec![
        cell_write("frequency", frequency, Hz::new(1_500.0)),
        cell_write("amplitude", amplitude, full_amplitude()).with_sound(),
    ]
}

fn start_oscillator(controls: OscillatorControls) {
    controls.frequency.store(Hz::new(1_500.0));
    controls.amplitude.store(full_amplitude());
}

#[test]
fn an_oscillator_wakes_for_each_of_its_cells() {
    wakes(
        2,
        || {
            Oscillator::<f64>::new(
                OscillatorWave::Saw,
                Hz::new(1_000.0),
                Amplitude::new(0.0).unwrap(),
            )
        },
        start_oscillator,
        oscillator_writes,
    );
}

#[test]
fn a_minblep_oscillator_wakes_for_each_of_its_cells() {
    wakes(
        2,
        || {
            MinBlepOscillator::<f64>::new(
                MinBlepWave::Saw,
                table(),
                Hz::new(1_000.0),
                Amplitude::new(0.0).unwrap(),
            )
        },
        start_oscillator,
        oscillator_writes,
    );
}

#[test]
fn a_wavetable_oscillator_wakes_for_each_of_its_cells() {
    fn start(controls: WavetableControls) {
        controls.frequency.store(Hz::new(1_500.0));
        controls.position.store(Normalized::clamped(1.0));
        controls.amplitude.store(full_amplitude());
    }
    fn writes(controls: WavetableControls) -> Vec<CellWrite> {
        let WavetableControls {
            frequency,
            amplitude,
            position,
        } = controls;
        vec![
            cell_write("frequency", frequency, Hz::new(1_500.0)),
            cell_write("amplitude", amplitude, full_amplitude()).with_sound(),
            cell_write("position", position, Normalized::clamped(1.0)),
        ]
    }
    let wave = |harmonic: f64| {
        (0..256_u16)
            .map(|n| (std::f64::consts::TAU * harmonic * f64::from(n) / 256.0).sin())
            .collect::<Vec<f64>>()
    };
    wakes(
        3,
        move || {
            WavetableOscillator::<f64>::new(
                std::sync::Arc::new(Wavetable::new(&[&wave(1.0), &wave(2.0)]).unwrap()),
                Hz::new(1_000.0),
                Amplitude::new(0.0).unwrap(),
                Normalized::clamped(0.0),
            )
        },
        start,
        writes,
    );
}

#[test]
fn a_noise_wakes_for_its_cell() {
    wakes(
        1,
        || Noise::<f64>::new(NoiseColour::Pink, 7, Amplitude::new(0.0).unwrap()),
        |controls| controls.amplitude.store(full_amplitude()),
        |NoiseControls { amplitude }| {
            vec![cell_write("amplitude", amplitude, full_amplitude()).with_sound()]
        },
    );
}

#[test]
fn a_chaos_wakes_for_each_of_its_cells() {
    wakes(
        2,
        || {
            let (node, controls, _) = Chaos::<f64>::new(
                ChaosSystem::logistic(LogisticRate::new(3.9).unwrap()),
                Amplitude::new(0.0).unwrap(),
            )
            .unwrap();
            (node, controls)
        },
        |controls: ChaosControls| controls.amplitude.store(full_amplitude()),
        |controls| {
            let ChaosCoefficients::Logistic { rate } = controls.coefficients else {
                panic!("a logistic map has a rate");
            };
            vec![
                cell_write("amplitude", controls.amplitude, full_amplitude()).with_sound(),
                cell_write("rate", rate, LogisticRate::new(3.5).unwrap()),
            ]
        },
    );
}

#[test]
fn a_pulse_wakes_for_each_of_its_cells() {
    wakes(
        3,
        || {
            PulseOscillator::<f64>::new(
                Hz::new(1_000.0),
                Amplitude::new(0.0).unwrap(),
                Normalized::clamped(0.5),
            )
        },
        |controls: PulseControls| {
            controls.width.store(Normalized::clamped(0.25));
            controls.amplitude.store(full_amplitude());
        },
        |PulseControls {
             frequency,
             amplitude,
             width,
         }| {
            vec![
                cell_write("frequency", frequency, Hz::new(1_500.0)),
                cell_write("amplitude", amplitude, full_amplitude()).with_sound(),
                cell_write("width", width, Normalized::clamped(0.25)),
            ]
        },
    );
}

fn start_synced(controls: SyncedControls) {
    controls.slave.store(Hz::new(2_700.0));
    controls.amplitude.store(full_amplitude());
}

fn synced_writes(controls: SyncedControls) -> Vec<CellWrite> {
    let SyncedControls {
        master,
        slave,
        amplitude,
    } = controls;
    vec![
        cell_write("master", master, Hz::new(1_500.0)),
        cell_write("slave", slave, Hz::new(2_700.0)),
        cell_write("amplitude", amplitude, full_amplitude()).with_sound(),
    ]
}

#[test]
fn a_synced_oscillator_wakes_for_each_of_its_cells() {
    wakes(
        3,
        || {
            SyncedOscillator::<f64>::new(
                OscillatorWave::Saw,
                Hz::new(1_000.0),
                Hz::new(2_500.0),
                Amplitude::new(0.0).unwrap(),
            )
        },
        start_synced,
        synced_writes,
    );
}

#[test]
fn a_minblep_synced_oscillator_wakes_for_each_of_its_cells() {
    wakes(
        3,
        || {
            MinBlepSynced::<f64>::new(
                MinBlepWave::Saw,
                table(),
                Hz::new(1_000.0),
                Hz::new(2_500.0),
                Amplitude::new(0.0).unwrap(),
            )
        },
        start_synced,
        synced_writes,
    );
}
