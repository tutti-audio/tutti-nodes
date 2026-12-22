//! A cell written while a reverb is skipped is heard from the first call after it, against the same
//! reverb called through the silence. The decorrelator and the early reflections have no case: they
//! have no cells.

use tutti_buffers::ChannelMap;
use tutti_dsp_reverb::{MaxDecay, SpringLayout};
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{Instance, Shape, SkipWrite, write_while_skipped_is_heard};
use tutti_nodes_reverb::{Fdn, Freeverb, Plate, Spring};
use tutti_units::Seconds;

/// The blocks of silence, longer than the tail of every reverb here, at decays of a quarter of a
/// second, and the hundred blocks that follow the write. A pre-delay glides at an eighth of a
/// second a second, so a move of 5 ms is over in the 100 silent blocks that follow the write.
const SILENT: usize = 6_000;

fn heard<N: Node<f64> + 'static, W: FnOnce() + 'static>(
    controls: usize,
    mut make: impl FnMut() -> (N, W),
) {
    // The wet signal comes back a pre-delay after the input does: 100 blocks are 133 ms.
    let script = SkipWrite {
        after: 100,
        ..SkipWrite::new(SILENT)
    };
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
        script,
        1e-5,
    );
}

fn short() -> Seconds {
    Seconds::new(0.25)
}

#[test]
fn a_plate_pre_delay_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(9, || {
        let (node, controls) = Plate::new(ChannelMap::MONO, MaxDecay::DEFAULT);
        controls.decay.store(short());
        (node, move || controls.pre_delay.store(Seconds::new(0.005)))
    });
}

#[test]
fn an_fdn_pre_delay_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(10, || {
        let (node, controls) = Fdn::new(ChannelMap::MONO, 8, MaxDecay::DEFAULT);
        controls.low.store(short());
        controls.mid.store(short());
        controls.high.store(short());
        (node, move || controls.pre_delay.store(Seconds::new(0.005)))
    });
}

#[test]
fn a_freeverb_pre_delay_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(5, || {
        let (node, controls) = Freeverb::new(ChannelMap::MONO);
        controls.room.store(tutti_units::Mix::new(0.0).unwrap());
        (node, move || controls.pre_delay.store(Seconds::new(0.005)))
    });
}

#[test]
fn a_spring_pre_delay_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(5, || {
        let (node, controls) = Spring::new(ChannelMap::MONO, SpringLayout::DEFAULT);
        controls.decay.store(short());
        (node, move || controls.pre_delay.store(Seconds::new(0.005)))
    });
}
