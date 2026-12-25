//! A cell written while a filter node is skipped wakes it, and the node plays as the same node
//! called through the silence does. The state-variable filter has its cases in the `svf` binary.

use std::num::NonZeroUsize;
use tutti_buffers::ChannelMap;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{
    CellWrite, Instance, Shape, SkipWrite, every_cell_wakes, first_call_equals_silence_before,
    write_while_skipped_is_heard,
};
use tutti_nodes_filter::{
    AnalogControls, BandShape, Bell, Comb, CombControls, CombForm, Crossover, CrossoverControls,
    Cut, CutControls, DcBlocker, DcBlockerControls, DiodeLadder, DiodeSaturation, EqBand,
    EqControls, GraphicBands, GraphicControls, GraphicEq, Ladder, LadderSaturation, LadderType,
    SallenKey, SallenKeyMode, SallenKeySaturation, Tilt, TiltControls,
};
use tutti_nodes_filter::{CutAlignment, CutDesign, FilterType, Order};
use tutti_param::{Param, ParamValue};
use tutti_units::{Bipolar, Db, Drive, Hz, Normalized, Q, Resonance};

/// The silence in blocks of 4 frames, 16 008 frames, for the nodes with a short tail.
const SILENT: usize = 4_002;

/// The same for the DC blocker and the graphic bank, 64 008 frames: the node called all along is
/// never cleared, and their low corners take that long to run down to the bound below. And for the
/// diode ladder, which with its saturators states no tail and is skipped only once every state is
/// exactly 0.
const LOW_SILENT: usize = 16_002;

/// What may be left of a ring in the node called all along, which is never cleared: -480 dB, far
/// under the last bit of any sample of the sound.
const LEFT: f64 = 1e-24;

/// Blocks of 4 frames, shorter than the dsp ramps of 16, so that a ramp the write starts is still
/// going when the sound comes. The silence ends 8 frames past a point of the grid (`silent` is 2
/// more than a multiple of 4): a write 2 blocks before the sound lands on a point.
fn script(silent: usize) -> SkipWrite {
    let mut script = SkipWrite::new(silent);
    script.block = 4;
    script
}

fn heard<N: Node<f64> + 'static, W: FnOnce() + 'static>(
    silent: usize,
    controls: usize,
    mut make: impl FnMut() -> (N, W),
) {
    write_while_skipped_is_heard(
        || {
            let (node, write) = make();
            (Instance::new(node), write)
        },
        Shape {
            signals: 1,
            controls,
        },
        RenderConfig::default(),
        script(silent),
        LEFT,
    );
}

/// Every cell of the node `make` gives, with a write for each, wakes it.
fn cells<N: Node<f64> + 'static>(
    silent: usize,
    controls: usize,
    mut make: impl FnMut() -> (N, Vec<CellWrite>),
) {
    every_cell_wakes(
        || {
            let (node, writes) = make();
            (Instance::new(node), writes)
        },
        Shape {
            signals: 1,
            controls,
        },
        0,
        RenderConfig::default(),
        script(silent),
        LEFT,
    );
}

fn cell_write<T: ParamValue + 'static>(name: &'static str, cell: Param<T>, value: T) -> CellWrite {
    CellWrite::new(name, move || cell.store(value))
}

/// The writes of the three cells of an analog filter.
fn analog_writes(controls: AnalogControls) -> Vec<CellWrite> {
    let AnalogControls {
        cutoff,
        resonance,
        drive,
    } = controls;
    vec![
        cell_write("cutoff", cutoff, Hz::new(6_000.0)),
        cell_write("resonance", resonance, Resonance::new(0.8).unwrap()),
        cell_write("drive", drive, Drive::new(4.0)),
    ]
}

/// The writes of the three cells of an equalizer band.
fn eq_writes(controls: EqControls) -> Vec<CellWrite> {
    let EqControls { frequency, q, gain } = controls;
    vec![
        cell_write("frequency", frequency, Hz::new(4_000.0)),
        cell_write("q", q, Q::new(2.0).unwrap()),
        cell_write("gain", gain, Db::new(12.0)),
    ]
}

#[test]
fn a_comb_gain_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(SILENT, 1, || {
        let (node, controls) = Comb::new(
            ChannelMap::MONO,
            CombForm::Feedforward,
            NonZeroUsize::new(8).unwrap(),
            Bipolar::new(0.5).unwrap(),
        );
        (node, move || {
            controls.gain.store(Bipolar::new(-0.5).unwrap());
        })
    });
}

#[test]
fn a_cut_cutoff_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(SILENT, 1, || {
        let design = CutDesign::new(
            FilterType::LowPass,
            CutAlignment::Butterworth(Order::new(4).unwrap()),
        )
        .unwrap();
        let (node, controls) = Cut::new(ChannelMap::MONO, design, Hz::new(1_000.0));
        (node, move || controls.cutoff.store(Hz::new(6_000.0)))
    });
}

#[test]
fn a_dc_blocker_corner_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(LOW_SILENT, 1, || {
        let (node, controls) = DcBlocker::new(ChannelMap::MONO, Hz::new(100.0));
        (node, move || controls.corner.store(Hz::new(4_000.0)))
    });
}

#[test]
fn a_diode_ladder_cutoff_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(LOW_SILENT, 3, || {
        let (node, controls) = DiodeLadder::new(
            ChannelMap::MONO,
            DiodeSaturation::Tanh,
            Hz::new(1_000.0),
            Resonance::new(0.5).unwrap(),
            Drive::UNITY,
        );
        (node, move || controls.cutoff.store(Hz::new(6_000.0)))
    });
}

#[test]
fn a_ladder_cutoff_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(SILENT, 3, || {
        let (node, controls) = Ladder::new(
            ChannelMap::MONO,
            LadderType::LP24,
            LadderSaturation::Input,
            Hz::new(1_000.0),
            Resonance::new(0.5).unwrap(),
            Drive::UNITY,
        );
        (node, move || controls.cutoff.store(Hz::new(6_000.0)))
    });
}

#[test]
fn a_sallen_key_cutoff_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(SILENT, 3, || {
        let (node, controls) = SallenKey::new(
            ChannelMap::MONO,
            SallenKeyMode::LowPass,
            SallenKeySaturation::Linear,
            Hz::new(1_000.0),
            Resonance::new(0.5).unwrap(),
            Drive::UNITY,
        );
        (node, move || controls.cutoff.store(Hz::new(6_000.0)))
    });
}

#[test]
fn a_bell_gain_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(SILENT, 3, || {
        let (node, controls) = Bell::new(
            ChannelMap::MONO,
            Hz::new(2_000.0),
            Q::BUTTERWORTH,
            Db::new(0.0),
        );
        (node, move || controls.gain.store(Db::new(12.0)))
    });
}

#[test]
fn an_eq_band_gain_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(SILENT, 3, || {
        let (node, controls) = EqBand::new(
            ChannelMap::MONO,
            BandShape::LowShelf,
            Hz::new(2_000.0),
            Q::BUTTERWORTH,
            Db::new(0.0),
        );
        (node, move || controls.gain.store(Db::new(12.0)))
    });
}

#[test]
fn a_tilt_gain_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(SILENT, 2, || {
        let (node, controls) = Tilt::new(ChannelMap::MONO, Hz::new(2_000.0), Db::new(0.0));
        (node, move || controls.gain.store(Db::new(12.0)))
    });
}

#[test]
fn a_graphic_band_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(LOW_SILENT, 10, || {
        let (node, controls) = GraphicEq::new(ChannelMap::MONO, GraphicBands::Octave);
        (node, move || controls.gains[6].store(Db::new(12.0)))
    });
}

#[test]
fn a_crossover_split_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(SILENT, 1, || {
        let (node, controls) = Crossover::new(ChannelMap::MONO, &[Hz::new(500.0)]).unwrap();
        (node, move || controls.splits[0].store(Hz::new(5_000.0)))
    });
}

#[test]
fn every_cell_of_the_feedforward_comb_wakes_it() {
    cells(SILENT, 1, || {
        let (node, controls) = Comb::new(
            ChannelMap::MONO,
            CombForm::Feedforward,
            NonZeroUsize::new(8).unwrap(),
            Bipolar::new(0.5).unwrap(),
        );
        let CombControls { gain, damping } = controls;
        let mut writes = vec![cell_write("gain", gain, Bipolar::new(-0.5).unwrap())];
        writes
            .extend(damping.map(|cell| cell_write("damping", cell, Normalized::new(0.5).unwrap())));
        (node, writes)
    });
}

#[test]
fn every_cell_of_the_feedback_comb_wakes_it() {
    cells(SILENT, 2, || {
        let (node, controls) = Comb::new(
            ChannelMap::MONO,
            CombForm::Feedback,
            NonZeroUsize::new(8).unwrap(),
            Bipolar::new(0.5).unwrap(),
        );
        let CombControls { gain, damping } = controls;
        let mut writes = vec![cell_write("gain", gain, Bipolar::new(-0.5).unwrap())];
        writes
            .extend(damping.map(|cell| cell_write("damping", cell, Normalized::new(0.5).unwrap())));
        (node, writes)
    });
}

#[test]
fn every_cell_of_the_cut_filter_wakes_it() {
    cells(SILENT, 1, || {
        let design = CutDesign::new(
            FilterType::LowPass,
            CutAlignment::Butterworth(Order::new(4).unwrap()),
        )
        .unwrap();
        let (node, controls) = Cut::new(ChannelMap::MONO, design, Hz::new(1_000.0));
        let CutControls { cutoff } = controls;
        (node, vec![cell_write("cutoff", cutoff, Hz::new(6_000.0))])
    });
}

#[test]
fn every_cell_of_the_dc_blocker_wakes_it() {
    cells(LOW_SILENT, 1, || {
        let (node, controls) = DcBlocker::new(ChannelMap::MONO, Hz::new(100.0));
        let DcBlockerControls { corner } = controls;
        (node, vec![cell_write("corner", corner, Hz::new(4_000.0))])
    });
}

#[test]
fn every_cell_of_the_diode_ladder_wakes_it() {
    cells(LOW_SILENT, 3, || {
        let (node, controls) = DiodeLadder::new(
            ChannelMap::MONO,
            DiodeSaturation::Tanh,
            Hz::new(1_000.0),
            Resonance::new(0.5).unwrap(),
            Drive::UNITY,
        );
        (node, analog_writes(controls))
    });
}

#[test]
fn every_cell_of_the_ladder_wakes_it() {
    cells(SILENT, 3, || {
        let (node, controls) = Ladder::new(
            ChannelMap::MONO,
            LadderType::LP24,
            LadderSaturation::Input,
            Hz::new(1_000.0),
            Resonance::new(0.5).unwrap(),
            Drive::UNITY,
        );
        (node, analog_writes(controls))
    });
}

#[test]
fn every_cell_of_the_sallen_key_filter_wakes_it() {
    cells(SILENT, 3, || {
        let (node, controls) = SallenKey::new(
            ChannelMap::MONO,
            SallenKeyMode::LowPass,
            SallenKeySaturation::Linear,
            Hz::new(1_000.0),
            Resonance::new(0.5).unwrap(),
            Drive::UNITY,
        );
        (node, analog_writes(controls))
    });
}

#[test]
fn every_cell_of_the_bell_wakes_it() {
    cells(SILENT, 3, || {
        let (node, controls) = Bell::new(
            ChannelMap::MONO,
            Hz::new(2_000.0),
            Q::BUTTERWORTH,
            Db::new(0.0),
        );
        (node, eq_writes(controls))
    });
}

#[test]
fn every_cell_of_the_eq_band_wakes_it() {
    cells(SILENT, 3, || {
        let (node, controls) = EqBand::new(
            ChannelMap::MONO,
            BandShape::LowShelf,
            Hz::new(2_000.0),
            Q::BUTTERWORTH,
            Db::new(0.0),
        );
        (node, eq_writes(controls))
    });
}

#[test]
fn every_cell_of_the_tilt_wakes_it() {
    cells(SILENT, 2, || {
        let (node, controls) = Tilt::new(ChannelMap::MONO, Hz::new(2_000.0), Db::new(0.0));
        let TiltControls { centre, gain } = controls;
        let writes = vec![
            cell_write("centre", centre, Hz::new(4_000.0)),
            cell_write("gain", gain, Db::new(12.0)),
        ];
        (node, writes)
    });
}

#[test]
fn every_cell_of_the_graphic_bank_wakes_it() {
    cells(LOW_SILENT, 10, || {
        let (node, controls) = GraphicEq::new(ChannelMap::MONO, GraphicBands::Octave);
        let GraphicControls { gains } = controls;
        let writes = gains
            .into_iter()
            .map(|gain| cell_write("gain", gain, Db::new(12.0)))
            .collect();
        (node, writes)
    });
}

#[test]
fn every_cell_of_the_crossover_wakes_it() {
    cells(SILENT, 2, || {
        let (node, controls) =
            Crossover::new(ChannelMap::MONO, &[Hz::new(500.0), Hz::new(3_000.0)]).unwrap();
        let CrossoverControls { splits } = controls;
        let writes = splits
            .into_iter()
            .zip([1_000.0, 8_000.0])
            .map(|(split, to)| cell_write("split", split, Hz::new(to)))
            .collect();
        (node, writes)
    });
}

/// The node of `make`, its cell written before frame 0 and so after it was prepared, plays when
/// first called at frame 1003 as it does when called from frame 0: it takes the cell at once
/// there, not the value it was prepared with.
fn first_called_late<N: Node<f64> + 'static, W: FnOnce() + 'static>(
    controls: usize,
    mut make: impl FnMut() -> (N, W),
) {
    first_call_equals_silence_before(
        || {
            let (node, write) = make();
            Instance::<f64>::new(node).with_tweak_at(0, write)
        },
        Shape {
            signals: 1,
            controls,
        },
        RenderConfig::default(),
        1_003,
    );
}

#[test]
fn a_filter_node_first_called_late_takes_its_cells_at_once() {
    first_called_late(1, || {
        let (node, controls) = DcBlocker::new(ChannelMap::MONO, Hz::new(100.0));
        (node, move || controls.corner.store(Hz::new(4_000.0)))
    });
    first_called_late(1, || {
        let (node, controls) = Comb::new(
            ChannelMap::MONO,
            CombForm::Feedforward,
            NonZeroUsize::new(8).unwrap(),
            Bipolar::new(0.5).unwrap(),
        );
        (node, move || {
            controls.gain.store(Bipolar::new(-0.5).unwrap());
        })
    });
}

#[test]
fn a_crossover_first_called_late_takes_its_splits_at_once() {
    first_called_late(1, || {
        let (node, controls) = Crossover::new(ChannelMap::MONO, &[Hz::new(500.0)]).unwrap();
        (node, move || controls.splits[0].store(Hz::new(5_000.0)))
    });
}
