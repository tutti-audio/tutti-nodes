//! A source at an amplitude of zero is skipped, a write to any of its cells wakes it, and it plays
//! as the same source called all along does, bit for bit.

use crate::support::table;
use tutti_graph_contract::{
    Change, Gap, InputBlock, Instance, Shape, Source, change_while_skipped_is_heard,
    every_change_wakes,
};
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_oscillator::{
    Chaos, ChaosCoefficients, ChaosControls, ChaosSystem, LogisticRate, MinBlepWave, Noise,
    NoiseColour, NoiseControls, Oscillator, OscillatorControls, OscillatorWave, PulseControls,
    PulseOscillator, SyncedControls, SyncedOscillator, Wavetable, WavetableControls,
    WavetableOscillator,
};
use tutti_param::{Param, ParamValue};
use tutti_units::{Amplitude, Hz, Normalized};

/// The blocks of silence, more than the longest lead of a write.
const SILENT: usize = 300;

/// The script: a source's phase or stream stands while its amplitude input is marked silent, so the
/// node compared with has it marked too.
const fn script() -> Gap {
    Gap::new(SILENT).with_marked_reference()
}

fn cell_write<T: ParamValue + 'static>(name: &'static str, cell: Param<T>, value: T) -> Change {
    Change::new(name, move || cell.store(value))
}

fn full_amplitude() -> Amplitude {
    Amplitude::new(1.0).unwrap()
}

/// A write of one cell of a source, by the cell's name.
type Knob = (&'static str, Box<dyn FnOnce()>);

fn knob<T: ParamValue + 'static>(name: &'static str, cell: Param<T>, value: T) -> Knob {
    (name, Box::new(move || cell.store(value)))
}

/// What `node` plays over its first 2048 frames with nothing on its control inputs.
fn played<N: Node<f64> + 'static>(node: N, shape: Shape) -> Vec<f64> {
    let step = InputBlock::new(256, Source::Silence, Source::Silence);
    let instance = Instance::new(node);
    render_honouring_idle(instance, shape, RenderConfig::default(), &[step; 8])
        .blocks
        .into_iter()
        .flatten()
        .collect()
}

/// The source `make` gives, at an amplitude of zero, hears `write` made while it is skipped, and
/// each of the writes of its cells wakes it.
///
/// Nothing is heard from a source at an amplitude of zero, so the write of each cell but the
/// amplitude's sets the amplitude as well. That such a cell is heard itself is checked beside it,
/// against the amplitude set alone.
fn wakes<N: Node<f64> + 'static, C>(
    controls: usize,
    mut make: impl FnMut() -> (N, C),
    write: fn(C),
    amplitude: fn(&C) -> Param<Amplitude>,
    knobs: fn(C) -> Vec<Knob>,
) where
    C: 'static,
{
    let shape = Shape::new(0, controls);
    let config = RenderConfig::default();
    change_while_skipped_is_heard(
        || {
            let (node, cells) = make();
            (Instance::new(node), move || write(cells))
        },
        shape,
        config,
        script(),
        0.0,
    )
    .unwrap();
    every_change_wakes(
        || {
            let (node, cells) = make();
            let level = amplitude(&cells);
            let mut writes: Vec<Change> = knobs(cells)
                .into_iter()
                .map(|(name, set)| {
                    let level = level.clone();
                    Change::new(name, move || {
                        set();
                        level.store(full_amplitude());
                    })
                    .with_sound()
                })
                .collect();
            writes.push(cell_write("amplitude", level, full_amplitude()).with_sound());
            (Instance::new(node), writes)
        },
        shape,
        0,
        config,
        script(),
        0.0,
    )
    .unwrap();
    let (_, cells) = make();
    for at in 0..knobs(cells).len() {
        let (node, cells) = make();
        amplitude(&cells).store(full_amplitude());
        let level_alone = played(node, shape);
        let (node, cells) = make();
        amplitude(&cells).store(full_amplitude());
        let (name, set) = knobs(cells).swap_remove(at);
        set();
        assert!(played(node, shape) != level_alone, "`{name}` is not heard");
    }
}

fn oscillator_knobs(controls: OscillatorControls) -> Vec<Knob> {
    let OscillatorControls {
        frequency,
        amplitude: _,
    } = controls;
    vec![knob("frequency", frequency, Hz::new(1_500.0))]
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
        |controls| controls.amplitude.clone(),
        oscillator_knobs,
    );
}

#[test]
fn a_minblep_oscillator_wakes_for_each_of_its_cells() {
    wakes(
        2,
        || {
            Oscillator::<f64>::with_min_blep(
                MinBlepWave::Saw,
                table(),
                Hz::new(1_000.0),
                Amplitude::new(0.0).unwrap(),
            )
        },
        start_oscillator,
        |controls| controls.amplitude.clone(),
        oscillator_knobs,
    );
}

#[test]
fn a_wavetable_oscillator_wakes_for_each_of_its_cells() {
    fn start(controls: WavetableControls) {
        controls.frequency.store(Hz::new(1_500.0));
        controls.position.store(Normalized::clamped(1.0));
        controls.amplitude.store(full_amplitude());
    }
    fn knobs(controls: WavetableControls) -> Vec<Knob> {
        let WavetableControls {
            frequency,
            amplitude: _,
            position,
        } = controls;
        vec![
            knob("frequency", frequency, Hz::new(1_500.0)),
            knob("position", position, Normalized::clamped(1.0)),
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
        |controls| controls.amplitude.clone(),
        knobs,
    );
}

#[test]
fn a_noise_wakes_for_its_cell() {
    wakes(
        1,
        || Noise::<f64>::new(NoiseColour::Pink, 7, Amplitude::new(0.0).unwrap()),
        |controls| controls.amplitude.store(full_amplitude()),
        |controls: &NoiseControls| controls.amplitude.clone(),
        |_| Vec::new(),
    );
}

#[test]
fn a_chaos_wakes_for_each_of_its_cells() {
    wakes(
        2,
        || {
            let (node, controls) = Chaos::<f64>::new(
                ChaosSystem::logistic(LogisticRate::new(3.9).unwrap()),
                Amplitude::new(0.0).unwrap(),
            )
            .unwrap();
            (node, controls)
        },
        |controls: ChaosControls| controls.amplitude.store(full_amplitude()),
        |controls| controls.amplitude.clone(),
        |controls| {
            let ChaosCoefficients::Logistic { rate } = controls.coefficients else {
                panic!("a logistic map has a rate");
            };
            vec![knob("rate", rate, LogisticRate::new(3.5).unwrap())]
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
        |controls| controls.amplitude.clone(),
        |PulseControls {
             frequency,
             amplitude: _,
             width,
         }| {
            vec![
                knob("frequency", frequency, Hz::new(1_500.0)),
                knob("width", width, Normalized::clamped(0.25)),
            ]
        },
    );
}

fn start_synced(controls: SyncedControls) {
    controls.slave.store(Hz::new(2_700.0));
    controls.amplitude.store(full_amplitude());
}

fn synced_knobs(controls: SyncedControls) -> Vec<Knob> {
    let SyncedControls {
        master,
        slave,
        amplitude: _,
    } = controls;
    vec![
        knob("master", master, Hz::new(1_500.0)),
        knob("slave", slave, Hz::new(2_700.0)),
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
        |controls| controls.amplitude.clone(),
        synced_knobs,
    );
}

#[test]
fn a_minblep_synced_oscillator_wakes_for_each_of_its_cells() {
    wakes(
        3,
        || {
            SyncedOscillator::<f64>::with_min_blep(
                MinBlepWave::Saw,
                table(),
                Hz::new(1_000.0),
                Hz::new(2_500.0),
                Amplitude::new(0.0).unwrap(),
            )
        },
        start_synced,
        |controls| controls.amplitude.clone(),
        synced_knobs,
    );
}
