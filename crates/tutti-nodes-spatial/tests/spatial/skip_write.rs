//! A cell written while a spatial node is skipped is heard from the first call after it, against the
//! same node called through the silence. The decoder, the fold, the mid/side matrix and the polarity
//! node have no case: they have no cells.

#[cfg(feature = "fft")]
use crate::hrtf::set;
use tutti_buffers::{AmbisonicFormat, AmbisonicOrder, ChannelMap};
use tutti_dsp_spatial::DistanceDesign;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{Instance, Shape, SkipWrite, write_while_skipped_is_heard};
use tutti_nodes_spatial::{
    AmbisonicEncoder, AmbisonicRotator, Distance, PanLaw, Panner, SpeakerLayout, Vbap, Width,
};
use tutti_units::{Azimuth, Direction, Elevation, Metres, Pan, StereoWidth};

fn heard<N: Node<f64> + 'static, W: FnOnce() + 'static>(
    signals: usize,
    controls: usize,
    mut make: impl FnMut() -> (N, W),
) {
    write_while_skipped_is_heard(
        || {
            let (node, write) = make();
            (Instance::new(node), write)
        },
        Shape { signals, controls },
        RenderConfig::default(),
        SkipWrite::new(600),
        1e-5,
    );
}

fn at(azimuth: f64) -> Direction {
    Direction::new(Azimuth::new(azimuth), Elevation::default())
}

fn first_order() -> AmbisonicFormat {
    AmbisonicFormat::ambix(AmbisonicOrder::new(1).unwrap())
}

#[test]
fn an_encoder_bearing_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(1, 2, || {
        let (node, controls) = AmbisonicEncoder::new(first_order(), at(0.0)).unwrap();
        (node, move || controls.azimuth.store(Azimuth::new(90.0)))
    });
}

#[test]
fn a_rotator_bearing_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(1, 3, || {
        let (node, controls) =
            AmbisonicRotator::new(first_order(), at(0.0), Azimuth::new(0.0)).unwrap();
        (node, move || controls.azimuth.store(Azimuth::new(90.0)))
    });
}

#[test]
fn a_distance_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(1, 1, || {
        let (node, controls) = Distance::new(
            ChannelMap::MONO,
            DistanceDesign::new(Metres::new(100.0).unwrap()),
            Metres::new(1.0).unwrap(),
        );
        (node, move || {
            controls.distance.store(Metres::new(10.0).unwrap())
        })
    });
}

#[cfg(feature = "fft")]
#[test]
fn an_hrtf_bearing_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(1, 2, || {
        let (node, controls) = tutti_nodes_spatial::Hrtf::new(set::<f64>(), at(60.0));
        (node, move || controls.azimuth.store(Azimuth::new(-60.0)))
    });
}

#[test]
fn a_pan_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(1, 1, || {
        let (node, controls) = Panner::new(PanLaw::Sine, Pan::new(0.0).unwrap());
        (node, move || controls.pan.store(Pan::new(0.75).unwrap()))
    });
}

#[test]
fn a_vbap_bearing_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(1, 2, || {
        let layout = SpeakerLayout::new(&[at(30.0), at(-30.0)]).unwrap();
        let (node, controls) = Vbap::new(layout, ChannelMap::STEREO, at(30.0)).unwrap();
        (node, move || controls.azimuth.store(Azimuth::new(-30.0)))
    });
}

#[test]
fn a_width_written_while_skipped_is_heard_from_the_first_call_after_it() {
    // The width has a stereo signal input. Two channels of the same noise have no side signal, so
    // the width is heard from the second channel's noise, which is its own.
    heard(1, 1, || {
        let (node, controls) = Width::new(StereoWidth::new(1.0).unwrap());
        (node, move || {
            controls.width.store(StereoWidth::new(0.0).unwrap())
        })
    });
}
