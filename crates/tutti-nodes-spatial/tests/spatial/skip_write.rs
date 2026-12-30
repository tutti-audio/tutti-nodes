//! A cell written while a spatial node is skipped wakes it, and the node plays as the same node
//! called through the silence does. The decoder, the fold, the mid/side matrix and the polarity
//! node have no case: they have no cells.
//!
//! The blocks are 8 frames, half the grid: a glide of 16 frames is unfinished when the woken node
//! is skipped again, and it has to move it on over the skipped frames.

#[cfg(feature = "fft")]
use crate::hrtf::{long_measurement_set, measurement_set};
use tutti_buffers::{AmbisonicFormat, AmbisonicOrder, ChannelMap};
use tutti_dsp_spatial::DistanceDesign;
use tutti_dsp_spatial::SpreadAngle;
use tutti_graph_contract::{
    Change, Gap, Instance, Shape, change_while_skipped_is_heard, every_change_wakes,
};
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_spatial::{
    AmbisonicEncoder, AmbisonicEncoderControls, AmbisonicRotator, AmbisonicRotatorControls,
    Distance, DistanceControls, PanLaw, Panner, PannerControls, SpeakerLayout, Vbap, VbapControls,
    Width, WidthControls,
};
#[cfg(feature = "fft")]
use tutti_nodes_spatial::{HrtfMeasurement, HrtfSet};
use tutti_param::{Param, ParamValue};
use tutti_units::{ArcDegrees, Azimuth, Direction, Elevation, Metres, Pan, StereoWidth};
#[cfg(feature = "fft")]
use tutti_units::{SampleRate, Samples};

/// The blocks of silence, longer than the tail of every node here and the 200 blocks that follow
/// the earliest write.
const SILENT: usize = 600;

fn script() -> Gap {
    Gap::new(SILENT).with_block(8).with_after(200)
}

fn heard<N: Node<f64> + 'static, W: FnOnce() + 'static>(
    controls: usize,
    bound: f64,
    mut make: impl FnMut() -> (N, W),
) {
    change_while_skipped_is_heard(
        || {
            let (node, write) = make();
            (Instance::new(node), write)
        },
        Shape::new(1, controls),
        RenderConfig::default(),
        script(),
        bound,
    )
    .unwrap();
}

/// Every cell of the node `make` gives, with a write for each, wakes it. Every cell here has a
/// control input.
fn cells<N: Node<f64> + 'static>(
    controls: usize,
    bound: f64,
    mut make: impl FnMut() -> (N, Vec<Change>),
) {
    every_change_wakes(
        || {
            let (node, writes) = make();
            (Instance::new(node), writes)
        },
        Shape::new(1, controls),
        0,
        RenderConfig::default(),
        script(),
        bound,
    )
    .unwrap();
}

/// The write of `value` to `cell`, as the cell `name`.
fn cell_write<T: ParamValue + 'static>(name: &'static str, cell: Param<T>, value: T) -> Change {
    Change::new(name, move || cell.store(value))
}

fn direction(azimuth: f64) -> Direction {
    Direction::new(Azimuth::new(azimuth), Elevation::default())
}

fn first_order() -> AmbisonicFormat {
    AmbisonicFormat::ambix(AmbisonicOrder::new(1).unwrap())
}

fn encoder() -> (AmbisonicEncoder<f64>, AmbisonicEncoderControls) {
    AmbisonicEncoder::new(first_order(), direction(0.0)).unwrap()
}

fn rotator() -> (AmbisonicRotator<f64>, AmbisonicRotatorControls) {
    AmbisonicRotator::new(first_order(), direction(0.0), ArcDegrees::new(0.0)).unwrap()
}

fn distance() -> (Distance<f64>, DistanceControls) {
    Distance::new(
        ChannelMap::MONO,
        DistanceDesign::new(Metres::new(100.0).unwrap()),
        Metres::new(1.0).unwrap(),
    )
}

fn panner() -> (Panner<f64>, PannerControls) {
    Panner::new(PanLaw::Sine, Pan::new(0.0).unwrap())
}

fn vbap() -> (Vbap<f64>, VbapControls) {
    let layout = SpeakerLayout::new(&[direction(30.0), direction(-30.0)]).unwrap();
    Vbap::new(layout, ChannelMap::STEREO, direction(30.0)).unwrap()
}

/// The direction at `azimuth` degrees, 45 degrees up.
fn above(azimuth: f64) -> Direction {
    Direction::new(Azimuth::new(azimuth), Elevation::new(45.0).unwrap())
}

fn vbap_with_height() -> (Vbap<f64>, VbapControls) {
    let layout = SpeakerLayout::new(&[direction(30.0), direction(-30.0), above(0.0)]).unwrap();
    let map = ChannelMap::default_for(3.into());
    Vbap::new(layout, map, direction(30.0)).unwrap()
}

/// A set with another response from above than from either side.
#[cfg(feature = "fft")]
fn measurement_set_with_height() -> std::sync::Arc<HrtfSet<f64>> {
    let responses: [[f64; 8]; 3] = [
        [1.0, 0.5, -0.25, 0.0, 0.125, 0.0, 0.0, -0.0625],
        [0.5, 0.0, 0.25, 0.125, 0.0, 0.0, 0.0625, 0.0],
        [0.25, -0.5, 0.0, 0.0, 0.0, 0.25, 0.0, 0.0],
    ];
    let measurement = |direction, at: usize| HrtfMeasurement {
        direction,
        left: &responses[at],
        right: &responses[2 - at],
    };
    let measurements = [
        measurement(direction(60.0), 0),
        measurement(direction(-60.0), 1),
        measurement(above(60.0), 2),
    ];
    let rate = SampleRate::HZ_48000;
    std::sync::Arc::new(HrtfSet::new(&measurements, rate, rate, Samples::new(8)).unwrap())
}

/// The width has a stereo signal input. Two channels of the same noise have no side signal, so the
/// width is heard from the second channel's noise, which is its own.
fn width() -> (Width<f64>, WidthControls) {
    Width::new(StereoWidth::new(1.0).unwrap())
}

#[test]
fn an_encoder_bearing_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(2, 0.0, || {
        let (node, controls) = encoder();
        (node, move || controls.azimuth.store(Azimuth::new(90.0)))
    });
}

#[test]
fn a_rotator_bearing_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(3, 0.0, || {
        let (node, controls) = rotator();
        (node, move || controls.azimuth.store(Azimuth::new(90.0)))
    });
}

#[test]
fn a_distance_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(1, 0.0, || {
        let (node, controls) = distance();
        (node, move || {
            controls.distance.store(Metres::new(10.0).unwrap())
        })
    });
}

#[test]
fn a_pan_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(1, 0.0, || {
        let (node, controls) = panner();
        (node, move || controls.pan.store(Pan::new(0.75).unwrap()))
    });
}

#[test]
fn a_vbap_bearing_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(3, 0.0, || {
        let (node, controls) = vbap();
        (node, move || controls.azimuth.store(Azimuth::new(-30.0)))
    });
}

#[test]
fn a_width_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(1, 0.0, || {
        let (node, controls) = width();
        (node, move || {
            controls.width.store(StereoWidth::new(0.0).unwrap())
        })
    });
}

#[test]
fn every_cell_of_the_encoder_wakes_it() {
    cells(2, 0.0, || {
        let (node, controls) = encoder();
        let AmbisonicEncoderControls { azimuth, elevation } = controls;
        let writes = vec![
            cell_write("azimuth", azimuth, Azimuth::new(90.0)),
            cell_write("elevation", elevation, Elevation::UP),
        ];
        (node, writes)
    });
}

#[test]
fn every_cell_of_the_rotator_wakes_it() {
    cells(3, 0.0, || {
        let (node, controls) = rotator();
        let AmbisonicRotatorControls {
            azimuth,
            elevation,
            roll,
        } = controls;
        let writes = vec![
            cell_write("azimuth", azimuth, Azimuth::new(90.0)),
            cell_write("elevation", elevation, Elevation::UP),
            cell_write("roll", roll, ArcDegrees::new(90.0)),
        ];
        (node, writes)
    });
}

#[test]
fn every_cell_of_the_distance_wakes_it() {
    cells(1, 0.0, || {
        let (node, controls) = distance();
        let DistanceControls { distance } = controls;
        let writes = vec![cell_write("distance", distance, Metres::new(10.0).unwrap())];
        (node, writes)
    });
}

#[test]
fn every_cell_of_the_panner_wakes_it() {
    cells(1, 0.0, || {
        let (node, controls) = panner();
        let PannerControls { pan } = controls;
        (node, vec![cell_write("pan", pan, Pan::new(0.75).unwrap())])
    });
}

#[test]
fn every_cell_of_vbap_wakes_it() {
    cells(3, 0.0, || {
        // A speaker above, so that the elevation moves the sound.
        let (node, controls) = vbap_with_height();
        let VbapControls {
            azimuth,
            elevation,
            spread,
        } = controls;
        let writes = vec![
            cell_write("azimuth", azimuth, Azimuth::new(-30.0)),
            cell_write("elevation", elevation, Elevation::UP),
            cell_write("spread", spread, SpreadAngle::new(90.0).unwrap()),
        ];
        (node, writes)
    });
}

#[test]
fn every_cell_of_the_width_wakes_it() {
    cells(1, 0.0, || {
        let (node, controls) = width();
        let WidthControls { width } = controls;
        let writes = vec![cell_write("width", width, StereoWidth::new(0.0).unwrap())];
        (node, writes)
    });
}

/// The bound of a renderer whose response is longer than a partition, the one `hrtf.rs` states for
/// its idle reports: a node that reported idle cleared its convolvers, where the node called through
/// the silence may keep the rounding of the FFT of its partitioned tail, under 1e-15. A response
/// with no partitioned tail is checked exactly.
#[cfg(feature = "fft")]
const PARTITIONED_BOUND: f64 = 1e-15;

#[cfg(feature = "fft")]
#[test]
fn an_hrtf_bearing_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(2, 0.0, || {
        let (node, controls) =
            tutti_nodes_spatial::Hrtf::new(measurement_set::<f64>(), direction(60.0));
        (node, move || controls.azimuth.store(Azimuth::new(-60.0)))
    });
}

#[cfg(feature = "fft")]
#[test]
fn a_long_response_bearing_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(2, PARTITIONED_BOUND, || {
        let (node, controls) =
            tutti_nodes_spatial::Hrtf::new(long_measurement_set::<f64>(1_000), direction(60.0));
        (node, move || controls.azimuth.store(Azimuth::new(-60.0)))
    });
}

#[cfg(feature = "fft")]
#[test]
fn every_cell_of_the_hrtf_wakes_it() {
    cells(2, 0.0, || {
        let (node, controls) =
            // A response from above, so that the elevation picks another.
            tutti_nodes_spatial::Hrtf::new(measurement_set_with_height(), direction(60.0));
        let tutti_nodes_spatial::HrtfControls { azimuth, elevation } = controls;
        let writes = vec![
            cell_write("azimuth", azimuth, Azimuth::new(-60.0)),
            cell_write("elevation", elevation, Elevation::UP),
        ];
        (node, writes)
    });
}
