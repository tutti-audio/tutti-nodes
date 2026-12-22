//! A cell written while a gain node is skipped is heard from the first call after it, against the
//! same node called through the silence.

use tutti_buffers::ChannelMap;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{Instance, Shape, SkipWrite, write_while_skipped_is_heard};
use tutti_nodes_gain::{Crossfade, Fade, FadeLaw, Gain, Mix};
use tutti_units::{Db, Gain as Weight, Normalized, Samples};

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
        SkipWrite::new(200),
        0.0,
    );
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
