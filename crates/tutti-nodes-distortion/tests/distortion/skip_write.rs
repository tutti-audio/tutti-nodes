//! A cell written while a distortion node is skipped wakes it, and the node plays as the same node
//! called through the silence does. The hysteresis stage has no case: its remanence
//! never fades, so it never reports idle.

use tutti_buffers::ChannelMap;
use tutti_dsp_nonlinear::{Curve, HysteresisMaterial, Waveshape};
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{
    CellWrite, Instance, Shape, SkipWrite, every_cell_wakes, first_call_equals_silence_before,
    write_while_skipped_is_heard,
};
use tutti_nodes_distortion::{
    BitCrusher, BitCrusherControls, ClipperDrive, DiodeClipper, DiodeClipperControls, Hysteresis,
    HysteresisDrive, TubeDrive, TubeStage, TubeStageControls, Waveshaper, WaveshaperControls,
};
use tutti_param::{Param, ParamValue};
use tutti_units::{BitDepth, Db, Drive, HoldFactor, Hz};

/// The silence in blocks of 4 frames for the nodes with a short tail, 12 008 frames.
const SILENT: usize = 3_002;

/// The same for the tube stage, 40 008 frames, after which its coupling capacitor, which the node
/// called all along never clears, has run down to the bound below.
const TUBE_SILENT: usize = 10_002;

/// What is left of the coupling capacitor's charge in the node called all along, at -480 dB: far
/// under the last bit of any sample of the sound.
const TUBE_LEFT: f64 = 1e-24;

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
    bound: f64,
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
        bound,
    );
}

/// Every cell of the node `make` gives, with a write for each, wakes it.
fn cells<N: Node<f64> + 'static>(
    silent: usize,
    bound: f64,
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
        bound,
    );
}

fn cell_write<T: ParamValue + 'static>(name: &'static str, cell: Param<T>, value: T) -> CellWrite {
    CellWrite::new(name, move || cell.store(value))
}

fn hold(frames: f64) -> HoldFactor {
    HoldFactor::new(frames).unwrap()
}

#[test]
fn a_crusher_depth_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(SILENT, 0.0, 2, || {
        let (node, controls) = BitCrusher::new(ChannelMap::MONO);
        (node, move || {
            controls.bits.store(BitDepth::new(3.0).unwrap())
        })
    });
}

#[test]
fn a_crusher_hold_written_while_skipped_counts_the_skip_at_the_old_hold() {
    heard(SILENT, 0.0, 2, || {
        let (node, controls) = BitCrusher::new(ChannelMap::MONO);
        controls.hold.store(hold(7.0));
        (node, move || controls.hold.store(hold(5.0)))
    });
}

#[test]
fn a_diode_clipper_drive_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(SILENT, 0.0, 2, || {
        let (node, controls) = DiodeClipper::new(ChannelMap::MONO, None);
        (node, move || {
            controls
                .drive
                .store(ClipperDrive::new(Db::new(-12.0)).unwrap())
        })
    });
}

#[test]
fn a_tube_stage_drive_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(TUBE_SILENT, TUBE_LEFT, 1, || {
        let (node, controls) = TubeStage::new(ChannelMap::MONO, None);
        (node, move || {
            controls.drive.store(TubeDrive::new(Db::new(12.0)).unwrap())
        })
    });
}

#[test]
fn a_waveshaper_drive_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(SILENT, 0.0, 1, || {
        let (node, controls) = Waveshaper::new(ChannelMap::MONO, Waveshape::new(Curve::Tanh), None);
        (node, move || controls.drive.store(Drive::new(4.0)))
    });
}

#[test]
fn every_cell_of_the_crusher_wakes_it() {
    cells(SILENT, 0.0, 2, || {
        let (node, controls) = BitCrusher::new(ChannelMap::MONO);
        let BitCrusherControls { bits, hold: count } = controls;
        let writes = vec![
            cell_write("bits", bits, BitDepth::new(3.0).unwrap()),
            cell_write("hold", count, hold(5.0)),
        ];
        (node, writes)
    });
}

#[test]
fn every_cell_of_the_diode_clipper_wakes_it() {
    cells(SILENT, 0.0, 2, || {
        let (node, controls) = DiodeClipper::new(ChannelMap::MONO, None);
        let DiodeClipperControls { cutoff, drive } = controls;
        let writes = vec![
            cell_write("cutoff", cutoff, Hz::new(500.0)),
            cell_write("drive", drive, ClipperDrive::new(Db::new(-12.0)).unwrap()),
        ];
        (node, writes)
    });
}

#[test]
fn every_cell_of_the_tube_stage_wakes_it() {
    cells(TUBE_SILENT, TUBE_LEFT, 1, || {
        let (node, controls) = TubeStage::new(ChannelMap::MONO, None);
        let TubeStageControls { drive } = controls;
        (
            node,
            vec![cell_write(
                "drive",
                drive,
                TubeDrive::new(Db::new(12.0)).unwrap(),
            )],
        )
    });
}

#[test]
fn every_cell_of_the_waveshaper_wakes_it() {
    cells(SILENT, 0.0, 1, || {
        let (node, controls) = Waveshaper::new(ChannelMap::MONO, Waveshape::new(Curve::Tanh), None);
        let WaveshaperControls { drive } = controls;
        (node, vec![cell_write("drive", drive, Drive::new(4.0))])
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
fn a_distortion_node_first_called_late_takes_its_cells_at_once() {
    first_called_late(2, || {
        let (node, controls) = BitCrusher::new(ChannelMap::MONO);
        (node, move || controls.hold.store(hold(5.0)))
    });
    first_called_late(2, || {
        let (node, controls) = DiodeClipper::new(ChannelMap::MONO, None);
        (node, move || {
            controls
                .drive
                .store(ClipperDrive::new(Db::new(-12.0)).unwrap())
        })
    });
    first_called_late(1, || {
        let (node, controls) = TubeStage::new(ChannelMap::MONO, None);
        (node, move || {
            controls.drive.store(TubeDrive::new(Db::new(12.0)).unwrap())
        })
    });
    first_called_late(1, || {
        let (node, controls) =
            Hysteresis::new(ChannelMap::MONO, HysteresisMaterial::default(), None);
        (node, move || {
            controls
                .drive
                .store(HysteresisDrive::new(Db::new(0.0)).unwrap())
        })
    });
}
