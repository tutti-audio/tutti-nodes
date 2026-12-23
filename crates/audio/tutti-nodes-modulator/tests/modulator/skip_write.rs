//! A cell written while a modulator node is skipped wakes it, and the node plays as the same node
//! called through the silence does. A carrier's frequency and a shift move the carrier's phase for
//! as long as they are in force, so those two are also read against that figure: the old value up to
//! the write's block and the new one from it on.

use std::f64::consts::TAU;
use tutti_buffers::{Block, ChannelCount, ChannelMap, Planes, PlanesMut};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_dsp_modulator as dsp;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{
    CellWrite, Instance, Shape, SkipWrite, every_cell_wakes, first_call_equals_silence_before,
    write_while_skipped_gives, write_while_skipped_is_heard,
};
use tutti_nodes_modulator::{
    AutoPan, AutoPanControls, FrequencyShifter, FrequencyShifterControls, LfoWave, RingModulator,
    RingModulatorControls, Tremolo, TremoloControls,
};
use tutti_param::{Param, ParamValue};
use tutti_units::{Bipolar, Hz, SampleRate, Samples};

const ONE: Shape = Shape {
    signals: 1,
    controls: 1,
};
const TWO: Shape = Shape {
    signals: 1,
    controls: 2,
};

/// The blocks of silence, longer than the tail of every node here and the hundred blocks that
/// follow the write.
const SILENT: usize = 600;

fn heard<N: Node<f64> + 'static, W: FnOnce() + 'static>(
    shape: Shape,
    mut make: impl FnMut() -> (N, W),
) {
    write_while_skipped_is_heard(
        || {
            let (node, write) = make();
            (Instance::new(node), write)
        },
        shape,
        RenderConfig::default(),
        SkipWrite::new(SILENT),
        0.0,
    );
}

#[test]
fn a_tremolo_depth_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(TWO, || {
        let (node, controls) = Tremolo::new(
            ChannelMap::MONO,
            LfoWave::Sine,
            Hz::new(5.0),
            Bipolar::new(0.2).unwrap(),
        );
        (node, move || {
            controls.depth.store(Bipolar::new(1.0).unwrap())
        })
    });
}

#[test]
fn an_auto_pan_depth_written_while_skipped_is_heard_from_the_first_call_after_it() {
    // The auto-pan has a stereo signal input.
    heard(TWO, || {
        let (node, controls) =
            AutoPan::new(LfoWave::Sine, Hz::new(5.0), Bipolar::new(0.2).unwrap());
        (node, move || {
            controls.depth.store(Bipolar::new(1.0).unwrap())
        })
    });
}

#[test]
fn a_carrier_frequency_written_while_skipped_applies_from_the_writes_block() {
    let script = SkipWrite::new(SILENT);
    write_while_skipped_gives(
        || {
            let (node, controls) = RingModulator::<f64>::new(ChannelMap::MONO, Hz::new(1_000.0));
            (Instance::new(node), move || {
                controls.frequency.store(Hz::new(1_500.0));
            })
        },
        ONE,
        RenderConfig::default(),
        script,
        |write, _, frame| {
            let cycles = (1_000.0 * write as f64 + 1_500.0 * (frame - write) as f64) / 48_000.0;
            script.signal.sample_at(0, 0, frame) * (TAU * cycles).sin()
        },
        1e-9,
    );
}

/// The sound that follows the silence of `script` through a shifter whose carrier ran at 1 kHz up
/// to graph frame `write` and at 1.5 kHz from there, its networks clear when the sound comes.
fn shifted_after(script: SkipWrite, write: usize) -> Vec<f64> {
    let aim = |shift| dsp::FrequencyShifterControls {
        shift: Hz::new(shift),
    };
    let mut shifter =
        dsp::FrequencyShifter::<f64>::new(ChannelCount::MONO, SampleRate::HZ_48000, &aim(1_000.0));
    let resumed = (4 + script.silent) * script.block;
    shifter.advance(Samples::new(write));
    shifter.retarget(&aim(1_500.0));
    shifter.advance(Samples::new(resumed - write));
    let input: Vec<f64> = (0..script.after * script.block)
        .map(|n| script.signal.sample_at(0, 0, (resumed + n) as u64))
        .collect();
    let mut output = vec![0.0; input.len()];
    let zeros = vec![0.0; input.len()];
    let shift = Modulation {
        law: Offset::Linear,
        frames: &zeros,
    };
    let mut block = Block::new(
        Planes::new(&input, ChannelCount::MONO).unwrap(),
        PlanesMut::new(&mut output, ChannelCount::MONO).unwrap(),
    )
    .unwrap();
    shifter
        .process(dsp::FrequencyShifterSignals { shift }, &mut block)
        .unwrap();
    output
}

#[test]
fn a_shift_written_while_skipped_applies_from_the_writes_block() {
    let script = SkipWrite::new(SILENT);
    let resumed = (4 + SILENT) * script.block;
    let mut wanted: Option<(u64, Vec<f64>)> = None;
    write_while_skipped_gives(
        || {
            let (node, controls) = FrequencyShifter::<f64>::new(ChannelMap::MONO, Hz::new(1_000.0));
            (Instance::new(node), move || {
                controls.shift.store(Hz::new(1_500.0));
            })
        },
        ONE,
        RenderConfig::default(),
        script,
        move |write, _, frame| {
            if wanted.as_ref().is_none_or(|(at, _)| *at != write) {
                let at = usize::try_from(write).unwrap();
                wanted = Some((write, shifted_after(script, at)));
            }
            let (_, output) = wanted.as_ref().unwrap();
            output[usize::try_from(frame).unwrap() - resumed]
        },
        1e-9,
    );
}

/// The write of `value` to `cell`, as the cell `name`.
fn cell_write<T: ParamValue + 'static>(name: &'static str, cell: Param<T>, value: T) -> CellWrite {
    CellWrite::new(name, move || cell.store(value))
}

/// Every cell of the node `make` gives, with a write for each, wakes it.
fn cells<N: Node<f64> + 'static>(
    shape: Shape,
    script: SkipWrite,
    mut make: impl FnMut() -> (N, Vec<CellWrite>),
) {
    every_cell_wakes(
        || {
            let (node, writes) = make();
            (Instance::new(node), writes)
        },
        shape,
        0,
        RenderConfig::default(),
        script,
        0.0,
    );
}

#[test]
fn every_cell_of_the_tremolo_wakes_it() {
    cells(TWO, SkipWrite::new(SILENT), || {
        let (node, controls) = Tremolo::new(
            ChannelMap::MONO,
            LfoWave::Sine,
            Hz::new(5.0),
            Bipolar::new(0.2).unwrap(),
        );
        let TremoloControls { rate, depth } = controls;
        let writes = vec![
            cell_write("rate", rate, Hz::new(7.0)),
            cell_write("depth", depth, Bipolar::new(1.0).unwrap()),
        ];
        (node, writes)
    });
}

#[test]
fn every_cell_of_the_auto_pan_wakes_it() {
    cells(TWO, SkipWrite::new(SILENT), || {
        let (node, controls) =
            AutoPan::new(LfoWave::Sine, Hz::new(5.0), Bipolar::new(0.2).unwrap());
        let AutoPanControls { rate, depth } = controls;
        let writes = vec![
            cell_write("rate", rate, Hz::new(7.0)),
            cell_write("depth", depth, Bipolar::new(1.0).unwrap()),
        ];
        (node, writes)
    });
}

#[test]
fn every_cell_of_the_ring_modulator_wakes_it() {
    cells(ONE, SkipWrite::new(SILENT), || {
        let (node, controls) = RingModulator::new(ChannelMap::MONO, Hz::new(1_000.0));
        let RingModulatorControls { frequency } = controls;
        (
            node,
            vec![cell_write("frequency", frequency, Hz::new(1_500.0))],
        )
    });
}

#[test]
fn every_cell_of_the_frequency_shifter_wakes_it() {
    // The networks ring under the idle floor long after the node reports: the node called all along
    // is given its silent inputs marked, so it clears where the skipped one does.
    cells(ONE, SkipWrite::new(SILENT).with_marked_reference(), || {
        let (node, controls) = FrequencyShifter::new(ChannelMap::MONO, Hz::new(1_000.0));
        let FrequencyShifterControls { shift } = controls;
        (node, vec![cell_write("shift", shift, Hz::new(1_500.0))])
    });
}

/// A node first called at frame 1003 whose cells were written before that call plays as the node
/// there from frame 0 with the same write: it takes the cells at once, and its carrier or wave ran
/// the frames before at the written value.
fn written_before_the_first_call<N: Node<f64> + 'static, W: FnOnce() + 'static>(
    shape: Shape,
    mut make: impl FnMut() -> (N, W),
) {
    first_call_equals_silence_before(
        || {
            let (node, write) = make();
            Instance::new(node).with_tweak_at(0, write)
        },
        shape,
        RenderConfig::default(),
        1_003,
    );
}

#[test]
fn a_tremolo_added_mid_stream_takes_the_cells_written_before_its_first_call() {
    written_before_the_first_call(TWO, || {
        let (node, controls) = Tremolo::new(
            ChannelMap::MONO,
            LfoWave::Sine,
            Hz::new(5.0),
            Bipolar::new(0.2).unwrap(),
        );
        (node, move || {
            controls.rate.store(Hz::new(7.0));
            controls.depth.store(Bipolar::new(1.0).unwrap());
        })
    });
}

#[test]
fn an_auto_pan_added_mid_stream_takes_the_cells_written_before_its_first_call() {
    written_before_the_first_call(TWO, || {
        let (node, controls) =
            AutoPan::new(LfoWave::Sine, Hz::new(5.0), Bipolar::new(0.2).unwrap());
        (node, move || {
            controls.rate.store(Hz::new(7.0));
            controls.depth.store(Bipolar::new(1.0).unwrap());
        })
    });
}

#[test]
fn a_ring_modulator_added_mid_stream_takes_the_frequency_written_before_its_first_call() {
    written_before_the_first_call(ONE, || {
        let (node, controls) = RingModulator::new(ChannelMap::MONO, Hz::new(1_000.0));
        (node, move || controls.frequency.store(Hz::new(1_500.0)))
    });
}

#[test]
fn a_shifter_added_mid_stream_takes_the_shift_written_before_its_first_call() {
    written_before_the_first_call(ONE, || {
        let (node, controls) = FrequencyShifter::new(ChannelMap::MONO, Hz::new(1_000.0));
        (node, move || controls.shift.store(Hz::new(1_500.0)))
    });
}
