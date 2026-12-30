//! A cell written while a gain node is skipped wakes it, and the node plays as the same node
//! called through the silence does, bit for bit.

use tutti_buffers::ChannelMap;
use tutti_graph_contract::{
    Change, Gap, Instance, Shape, change_while_skipped_is_heard, every_change_wakes,
    first_call_equals_silence_before,
};
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_gain::{
    Crossfade, CrossfadeControls, Fade, FadeControls, FadeLaw, Gain, GainControls, Mix, MixControls,
};
use tutti_param::{Param, ParamValue};
use tutti_units::{Db, Gain as Weight, Normalized, Samples};

/// The silence in blocks.
const SILENT: usize = 202;

/// Blocks of 4 frames, shorter than the ramps of 16 frames, so that a ramp the write starts is
/// still going when the sound comes. The silence ends 8 frames past a point of the grid, so a write
/// 2 blocks before the sound lands on a point.
fn script() -> Gap {
    let mut script = Gap::new(SILENT);
    script.block = 4;
    script
}

fn heard<N: Node<f64> + 'static, W: FnOnce() + 'static>(
    signals: usize,
    controls: usize,
    mut make: impl FnMut() -> (N, W),
) {
    change_while_skipped_is_heard(
        || {
            let (node, write) = make();
            (Instance::new(node), write)
        },
        Shape::new(signals, controls),
        RenderConfig::default(),
        script(),
        0.0,
    )
    .unwrap();
}

/// Every cell of the node `make` gives, with a write for each, wakes it.
fn cells<N: Node<f64> + 'static>(
    signals: usize,
    controls: usize,
    mut make: impl FnMut() -> (N, Vec<Change>),
) {
    every_change_wakes(
        || {
            let (node, writes) = make();
            (Instance::new(node), writes)
        },
        Shape::new(signals, controls),
        0,
        RenderConfig::default(),
        script(),
        0.0,
    )
    .unwrap();
}

fn cell_write<T: ParamValue + 'static>(name: &'static str, cell: Param<T>, value: T) -> Change {
    Change::new(name, move || cell.store(value))
}

fn level(value: f64) -> Normalized {
    Normalized::new(value).unwrap()
}

#[test]
fn a_gain_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(1, 1, || {
        let (node, controls) = Gain::new(ChannelMap::MONO, Db::new(0.0));
        (node, move || controls.gain.store(Db::new(-12.0)))
    });
}

#[test]
fn a_fade_level_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(1, 1, || {
        let (node, controls) = Fade::new(
            ChannelMap::MONO,
            Samples::new(64),
            Normalized::new(1.0).unwrap(),
        );
        (node, move || {
            controls.level.store(Normalized::new(0.25).unwrap())
        })
    });
}

#[test]
fn a_crossfade_position_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(2, 1, || {
        let (node, controls) = Crossfade::new(
            ChannelMap::MONO,
            FadeLaw::default(),
            Normalized::new(0.0).unwrap(),
        );
        (node, move || {
            controls.position.store(Normalized::new(0.5).unwrap())
        })
    });
}

#[test]
fn a_mix_weight_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(2, 2, || {
        let (node, controls) = Mix::new(ChannelMap::MONO, &[Weight::new(1.0), Weight::new(0.0)]);
        (node, move || controls.weights[0].store(Weight::new(0.5)))
    });
}

#[test]
fn every_cell_of_the_gain_wakes_it() {
    cells(1, 1, || {
        let (node, controls) = Gain::new(ChannelMap::MONO, Db::new(0.0));
        let GainControls { gain } = controls;
        (node, vec![cell_write("gain", gain, Db::new(-12.0))])
    });
}

#[test]
fn every_cell_of_the_fade_wakes_it() {
    cells(1, 1, || {
        let (node, controls) = Fade::new(ChannelMap::MONO, Samples::new(64), level(1.0));
        let FadeControls { level: cell } = controls;
        (node, vec![cell_write("level", cell, level(0.25))])
    });
}

#[test]
fn every_cell_of_the_crossfade_wakes_it() {
    cells(2, 1, || {
        let (node, controls) = Crossfade::new(ChannelMap::MONO, FadeLaw::default(), level(0.0));
        let CrossfadeControls { position } = controls;
        (node, vec![cell_write("position", position, level(0.5))])
    });
}

#[test]
fn every_cell_of_the_mix_wakes_it() {
    cells(2, 2, || {
        let (node, controls) = Mix::new(ChannelMap::MONO, &[Weight::new(1.0), Weight::new(0.0)]);
        let MixControls { weights } = controls;
        let writes = weights
            .into_iter()
            .map(|weight| cell_write("weight", weight, Weight::new(0.5)))
            .collect();
        (node, writes)
    });
}

/// The node of `make`, its cell written before frame 0 and so after it was prepared, plays when
/// first called at frame 1003 as it does when called from frame 0: it takes the cell at once
/// there, with no ramp from the value it was prepared with.
fn first_called_late<N: Node<f64> + 'static, W: FnOnce() + 'static>(
    signals: usize,
    controls: usize,
    mut make: impl FnMut() -> (N, W),
) {
    first_call_equals_silence_before(
        || {
            let (node, write) = make();
            Instance::<f64>::new(node).with_tweak_at(0, write)
        },
        Shape::new(signals, controls),
        RenderConfig::default(),
        tutti_units::Frame::new(1_003),
    )
    .unwrap();
}

#[test]
fn a_gain_node_first_called_late_takes_its_cells_at_once() {
    first_called_late(1, 1, || {
        let (node, controls) = Gain::new(ChannelMap::MONO, Db::new(0.0));
        (node, move || controls.gain.store(Db::new(-12.0)))
    });
    first_called_late(1, 1, || {
        let (node, controls) = Fade::new(ChannelMap::MONO, Samples::new(64), level(1.0));
        (node, move || controls.level.store(level(0.25)))
    });
    first_called_late(2, 1, || {
        let (node, controls) = Crossfade::new(ChannelMap::MONO, FadeLaw::default(), level(0.0));
        (node, move || controls.position.store(level(0.5)))
    });
    first_called_late(2, 2, || {
        let (node, controls) = Mix::new(ChannelMap::MONO, &[Weight::new(1.0), Weight::new(0.0)]);
        (node, move || controls.weights[0].store(Weight::new(0.5)))
    });
}
