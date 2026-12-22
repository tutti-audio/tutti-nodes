//! A cell written while a distortion node is skipped is heard from the first call after it, against
//! the same node called through the silence. The hysteresis stage has no case: its remanence never
//! fades, so it never reports idle.

use tutti_buffers::ChannelMap;
use tutti_dsp_nonlinear::{Curve, Waveshape};
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{Instance, Shape, SkipWrite, write_while_skipped_is_heard};
use tutti_nodes_distortion::{BitCrusher, DiodeClipper, TubeStage, Waveshaper};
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

#[test]
fn a_waveshaper_drive_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(1, || {
        let (node, controls) = Waveshaper::new(ChannelMap::MONO, Waveshape::new(Curve::Tanh), None);
        (node, move || controls.drive.store(Drive::new(4.0)))
    });
}
