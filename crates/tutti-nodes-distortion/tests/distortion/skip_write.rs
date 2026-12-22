//! A cell written while a distortion node is skipped is heard from the first call after it, against
//! the same node called through the silence. The hysteresis stage has no case: its remanence never
//! fades, so it never reports idle.

use tutti_buffers::ChannelMap;
use tutti_dsp_nonlinear::{Curve, Waveshape};
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{
    CellWrite, Instance, Shape, SkipWrite, every_cell_wakes, write_while_skipped_is_heard,
};
use tutti_nodes_distortion::{BitCrusher, DiodeClipper, TubeStage, Waveshaper, WaveshaperControls};
use tutti_units::{BitDepth, Db, Drive};

fn heard<N: Node<f64> + 'static, W: FnOnce() + 'static>(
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
        SkipWrite::new(600),
        1e-5,
    );
}

#[test]
fn a_crusher_depth_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(2, || {
        let (node, controls) = BitCrusher::new(ChannelMap::MONO);
        (node, move || {
            controls.bits.store(BitDepth::new(3.0).unwrap())
        })
    });
}

#[test]
fn a_diode_clipper_drive_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(2, || {
        let (node, controls) = DiodeClipper::new(ChannelMap::MONO, None);
        (node, move || controls.drive.store(Db::new(-12.0)))
    });
}

#[test]
fn a_tube_stage_drive_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(1, || {
        let (node, controls) = TubeStage::new(ChannelMap::MONO, None);
        (node, move || controls.drive.store(Db::new(12.0)))
    });
}

/// The waveshaper wakes for a write, and plays as one called all along does, bit for bit.
#[test]
fn a_waveshaper_drive_written_while_skipped_wakes_it() {
    let shape = Shape {
        signals: 1,
        controls: 1,
    };
    let make = || {
        let (node, controls) = Waveshaper::new(ChannelMap::MONO, Waveshape::new(Curve::Tanh), None);
        (Instance::<f64>::new(node), controls)
    };
    let config = RenderConfig::default();
    let script = SkipWrite::new(600).waking();
    write_while_skipped_is_heard(
        || {
            let (node, controls) = make();
            (node, move || controls.drive.store(Drive::new(4.0)))
        },
        shape,
        config,
        script,
        0.0,
    );
    every_cell_wakes(
        || {
            let (node, controls) = make();
            let WaveshaperControls { drive } = controls;
            let write = CellWrite::new("drive", move || drive.store(Drive::new(4.0)));
            (node, vec![write])
        },
        shape,
        0,
        config,
        script,
        0.0,
    );
}
