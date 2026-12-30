//! A cell written while the state-variable filter is skipped wakes it, and the filter plays as the
//! same one called through the silence does.

use tutti_buffers::ChannelMap;
use tutti_graph_contract::{
    Change, Gap, Instance, Shape, change_while_skipped_is_heard, every_change_wakes,
    first_call_equals_silence_before,
};
use tutti_graph_node::RenderConfig;
use tutti_nodes_filter::{Response, Svf, SvfControls};
use tutti_param::{Param, ParamValue};
use tutti_units::{Hz, Q};

const SHAPE: Shape = Shape::new(1, 2);

/// What may be left of a ring in the filter called all along, which is never cleared: -480 dB.
const LEFT: f64 = 1e-24;

/// Blocks of 4 frames, shorter than the dsp ramp of 16, and a silence of 16 008 frames that ends 8
/// frames past a point of the grid.
fn script() -> Gap {
    let mut script = Gap::new(4_002);
    script.block = 4;
    script
}

fn filter() -> (Instance<f64>, SvfControls) {
    let (node, controls) = Svf::<f64>::new(
        ChannelMap::MONO,
        Response::LowPass,
        Hz::new(1_000.0),
        Q::BUTTERWORTH,
    );
    (Instance::new(node), controls)
}

fn cell_write<T: ParamValue + 'static>(name: &'static str, cell: Param<T>, value: T) -> Change {
    Change::new(name, move || cell.store(value))
}

#[test]
fn a_cutoff_written_while_skipped_is_heard_from_the_first_call_after_it() {
    change_while_skipped_is_heard(
        || {
            let (node, controls) = filter();
            (node, move || controls.cutoff.store(Hz::new(6_000.0)))
        },
        SHAPE,
        RenderConfig::default(),
        script(),
        LEFT,
    )
    .unwrap();
}

#[test]
fn every_cell_of_the_svf_wakes_it() {
    every_change_wakes(
        || {
            let (node, controls) = filter();
            let SvfControls {
                cutoff,
                resonance,
                response,
            } = controls;
            let writes = vec![
                cell_write("cutoff", cutoff, Hz::new(6_000.0)),
                cell_write("resonance", resonance, Q::new(4.0).unwrap()),
                cell_write("response", response, Response::HighPass),
            ];
            (node, writes)
        },
        SHAPE,
        1,
        RenderConfig::default(),
        script(),
        LEFT,
    )
    .unwrap();
}

#[test]
fn a_filter_first_called_late_takes_its_cells_at_once() {
    first_call_equals_silence_before(
        || {
            let (node, controls) = filter();
            node.with_tweak_at(0, move || controls.cutoff.store(Hz::new(6_000.0)))
        },
        SHAPE,
        RenderConfig::default(),
        tutti_units::Frame::new(1_003),
    )
    .unwrap();
}
