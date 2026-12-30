//! A node first called mid-stream plays as the same node called from frame 0 through silence, with
//! its cells as they were built and with a cell written before its first call.

#[cfg(feature = "fft")]
use crate::hrtf::long_measurement_set;
use tutti_buffers::{AmbisonicFormat, AmbisonicOrder, ChannelMap};
use tutti_dsp_spatial::DistanceDesign;
use tutti_graph_contract::{Instance, Shape, first_call_equals_silence_before};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor, RenderConfig};
use tutti_nodes_spatial::{
    AmbisonicEncoder, AmbisonicRotator, Distance, PanLaw, Panner, SpeakerLayout, Vbap, Width,
};
use tutti_units::{ArcDegrees, Azimuth, Direction, Elevation, Metres, Pan, StereoWidth};

/// A node whose cell is written once it is prepared, so that the write is made before the first
/// call and the dsp is built on the value before it.
struct Written<N, W> {
    node: N,
    write: Option<W>,
}

impl<N: Node<f64>, W: FnOnce() + Send> Node<f64> for Written<N, W> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let prepared = self.node.prepare(cx)?;
        if let Some(write) = self.write.take() {
            write();
        }
        Ok(prepared)
    }
}

/// The check for a node of one signal input and `controls` control inputs: first called off the
/// grid at frames 3 and 1003 as it was built, and at frame 1003 with the write of `make` made
/// before the first call (at frame 3 the node called from frame 0 is still gliding to it).
fn first_call<N: Node<f64> + 'static, W: FnOnce() + Send + 'static>(
    controls: usize,
    mut make: impl FnMut() -> (N, W),
) {
    let shape = Shape::new(1, controls);
    let config = RenderConfig::default();
    for first in [3, 1003] {
        first_call_equals_silence_before(
            || Instance::new(make().0),
            shape,
            config,
            tutti_units::Frame::new(first),
        )
        .unwrap();
    }
    let written = || {
        let (node, write) = make();
        Instance::new(Written {
            node,
            write: Some(write),
        })
    };
    first_call_equals_silence_before(written, shape, config, tutti_units::Frame::new(1003))
        .unwrap();
}

fn direction(azimuth: f64) -> Direction {
    Direction::new(Azimuth::new(azimuth), Elevation::default())
}

fn first_order() -> AmbisonicFormat {
    AmbisonicFormat::ambix(AmbisonicOrder::new(1).unwrap())
}

#[test]
fn an_encoder_first_called_late_plays_as_one_called_from_the_start() {
    first_call(2, || {
        let (node, controls) = AmbisonicEncoder::new(first_order(), direction(30.0)).unwrap();
        (node, move || controls.azimuth.store(Azimuth::new(-90.0)))
    });
}

#[test]
fn a_rotator_first_called_late_plays_as_one_called_from_the_start() {
    first_call(3, || {
        let (node, controls) =
            AmbisonicRotator::new(first_order(), direction(30.0), ArcDegrees::new(10.0)).unwrap();
        (node, move || controls.azimuth.store(Azimuth::new(-90.0)))
    });
}

#[test]
fn a_distance_first_called_late_plays_as_one_called_from_the_start() {
    first_call(1, || {
        let (node, controls) = Distance::new(
            ChannelMap::MONO,
            DistanceDesign::new(Metres::new(100.0).unwrap()),
            Metres::new(2.0).unwrap(),
        );
        // A move short enough to have arrived at frame 1003 at the slew of the design.
        (node, move || {
            controls.distance.store(Metres::new(2.1).unwrap())
        })
    });
}

#[cfg(feature = "fft")]
#[test]
fn a_renderer_first_called_late_plays_as_one_called_from_the_start() {
    for taps in [100, 1000] {
        first_call(2, || {
            let (node, controls) =
                tutti_nodes_spatial::Hrtf::new(long_measurement_set::<f64>(taps), direction(30.0));
            (node, move || controls.azimuth.store(Azimuth::new(-30.0)))
        });
    }
}

#[test]
fn a_panner_first_called_late_plays_as_one_called_from_the_start() {
    first_call(1, || {
        let (node, controls) = Panner::new(PanLaw::Sine, Pan::new(0.25).unwrap());
        (node, move || controls.pan.store(Pan::new(-0.75).unwrap()))
    });
}

#[test]
fn a_vbap_panner_first_called_late_plays_as_one_called_from_the_start() {
    first_call(3, || {
        let layout = SpeakerLayout::new(&[direction(30.0), direction(-30.0)]).unwrap();
        let (node, controls) = Vbap::new(layout, ChannelMap::STEREO, direction(10.0)).unwrap();
        (node, move || controls.azimuth.store(Azimuth::new(-20.0)))
    });
}

#[test]
fn a_width_first_called_late_plays_as_one_called_from_the_start() {
    first_call(1, || {
        let (node, controls) = Width::new(StereoWidth::new(0.5).unwrap());
        (node, move || {
            controls.width.store(StereoWidth::new(1.5).unwrap())
        })
    });
}
