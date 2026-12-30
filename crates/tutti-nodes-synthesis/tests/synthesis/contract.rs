//! The checks every source passes: it writes all it is asked for, does not depend on the cut,
//! keeps nothing of a control that is not a number and never reports idle.

use crate::support::{PARTIALS, RATE, additive, fm, fof, grains, quiet, shape, vosim};
use std::f64::consts::TAU;
use tutti_graph_contract::{
    Instance, non_finite_input_does_not_latch, output_does_not_depend_on_the_cut,
    process_does_not_allocate, writes_every_output_sample,
};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame};
use tutti_nodes_contract::assert_near;
use tutti_nodes_contract::render_honouring_idle;
use tutti_units::{Frame, Samples};

macro_rules! passes {
    ($controls:expr, $make:expr) => {{
        let config = RenderConfig::default();
        let shape = shape($controls);
        writes_every_output_sample(|| $make, shape, config).unwrap();
        non_finite_input_does_not_latch(|| $make, shape, config).unwrap();
        output_does_not_depend_on_the_cut(|| $make, shape, config).unwrap();
        process_does_not_allocate(|| $make, shape, config).unwrap();
        let report = render_honouring_idle($make, shape, config, &quiet(4_800));
        assert_eq!((report.reported, report.skipped), (0, 0));
    }};
}

#[test]
fn the_fm_voice_passes_the_checks() {
    passes!(4, Instance::new(fm::<f32>().0));
    passes!(4, Instance::new(fm::<f64>().0));
}

#[test]
fn the_additive_bank_passes_the_checks() {
    passes!(2, Instance::new(additive::<f32>().0));
}

#[test]
fn the_vosim_passes_the_checks() {
    passes!(4, Instance::new(vosim::<f32>().0));
}

#[test]
fn the_fof_passes_the_checks() {
    passes!(6, Instance::new(fof::<f32>(4).0));
}

#[test]
fn the_granular_player_passes_the_checks() {
    passes!(6, Instance::new(grains::<f32>(200, 4).0));
}

/// A write is taken at the node's first call, with no ramp from what it was prepared with.
#[test]
fn a_cell_written_before_the_first_call_is_played_from_its_first_frame() {
    let quiet = quiet(64);
    let heard = |written: bool| {
        let (node, controls) = additive::<f64>();
        let instance = Instance::new(node).with_tweak_at(0, move || {
            if written {
                controls.level.store(tutti_units::Amplitude::clamped(0.5));
            }
        });
        crate::support::play(instance, 2, &quiet)
    };
    let (plain, written) = (heard(false), heard(true));
    for (n, (plain, written)) in plain.into_iter().zip(written).enumerate() {
        assert_near(written, 0.5 * plain, 1e-9, &format!("frame {n}"));
    }
}

/// A node the graph adds mid-stream may be first called between two points of the grid: its cells
/// are read there, not at the next point.
#[test]
fn a_source_first_called_off_the_grid_plays_from_its_first_frame() {
    let (mut node, _) = additive::<f64>();
    let mut rig = NodeRig::prepare(&mut node, RenderConfig::default()).unwrap();
    let (out, _) = rig.declaration().audio_outputs().iter().next().unwrap();
    let frame = OutputFrame::new(
        Frame::new(5),
        Alignment::new(Samples::ZERO),
        Arrival::new(Samples::ZERO),
    );
    rig.run(Samples::new(8), frame).unwrap();
    let got = rig.audio_output(out).plane(0)[1];
    let want: f64 = PARTIALS[..2]
        .iter()
        .map(|&(ratio, a)| a * (TAU * ratio * 1_000.0 / RATE).sin())
        .sum();
    assert_near(got, want, 1e-6, "its second frame");
}
