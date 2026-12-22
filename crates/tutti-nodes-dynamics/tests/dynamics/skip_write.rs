//! A cell written while a dynamics node is skipped is heard from the first call after it, against the
//! same node called through the silence.

use tutti_buffers::ChannelMap;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{Instance, Shape, SkipWrite, write_while_skipped_is_heard};
use tutti_nodes_dynamics::{
    Brickwall, Compressor, Detection, DynamicEq, DynamicMode, EnvelopeFilter, Expander,
    FilterResponse, Gate, Key, Leveller, Limiter, Lookahead, Multiband, TransientShaper,
    TransientTimes, UpwardCompressor, UpwardExpander,
};
use tutti_units::{Db, Hz, Seconds};

/// The blocks of silence, longer than the tail of every node here and the hundred blocks that
/// follow the write.
const SILENT: usize = 1_500;

fn heard_over<N: Node<f64> + 'static, W: FnOnce() + 'static>(
    controls: usize,
    script: SkipWrite,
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
        script,
        1e-5,
    );
}

fn heard<N: Node<f64> + 'static, W: FnOnce() + 'static>(
    controls: usize,
    make: impl FnMut() -> (N, W),
) {
    heard_over(controls, SkipWrite::new(SILENT), make);
}

/// Times of 2 ms, so that a node rings out in the silence.
fn quick() -> Seconds {
    Seconds::new(0.002)
}

#[test]
fn a_compressor_makeup_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(5, || {
        let (node, controls) = Compressor::new(ChannelMap::MONO, Key::Own);
        controls.attack.store(quick());
        controls.release.store(quick());
        (node, move || controls.makeup.store(Db::new(6.0)))
    });
}

#[test]
fn an_upward_compressor_makeup_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(6, || {
        let (node, controls) = UpwardCompressor::new(ChannelMap::MONO, Key::Own);
        controls.attack.store(quick());
        controls.release.store(quick());
        // No range: the silence is left alone, and the node is skipped once its tail has run.
        controls.range.store(Db::new(0.0));
        (node, move || controls.makeup.store(Db::new(6.0)))
    });
}

#[test]
fn an_upward_expander_makeup_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(6, || {
        let (node, controls) = UpwardExpander::new(ChannelMap::MONO, Key::Own);
        controls.attack.store(quick());
        controls.release.store(quick());
        (node, move || controls.makeup.store(Db::new(6.0)))
    });
}

#[test]
fn a_gate_threshold_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(5, || {
        let (node, controls) = Gate::new(ChannelMap::MONO, Key::Own);
        controls.release.store(quick());
        (node, move || controls.threshold.store(Db::new(12.0)))
    });
}

#[test]
fn an_expander_threshold_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(6, || {
        let (node, controls) = Expander::new(ChannelMap::MONO, Key::Own);
        controls.release.store(quick());
        (node, move || controls.threshold.store(Db::new(12.0)))
    });
}

#[test]
fn a_limiter_ceiling_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(3, || {
        let (node, controls) =
            Limiter::new(ChannelMap::MONO, Lookahead::DEFAULT, Detection::default());
        controls.release.store(quick());
        (node, move || controls.ceiling.store(Db::new(-18.0)))
    });
}

#[test]
fn a_brickwall_ceiling_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(1, || {
        let (node, controls) = Brickwall::new(ChannelMap::MONO);
        (node, move || controls.ceiling.store(Db::new(-18.0)))
    });
}

#[test]
fn a_leveller_target_written_while_skipped_is_heard_from_the_first_call_after_it() {
    // The gain moves once a reading of the loudness is in, 400 ms after the sound comes back.
    let script = SkipWrite {
        after: 600,
        ..SkipWrite::new(4_000)
    };
    heard_over(6, script, || {
        let (node, controls) = Leveller::new(ChannelMap::MONO);
        controls.attack.store(quick());
        controls.release.store(quick());
        (node, move || controls.target.store(Db::new(-40.0)))
    });
}

#[test]
fn a_transient_amount_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(2, || {
        let (node, controls) = TransientShaper::new(ChannelMap::MONO, TransientTimes::default());
        (node, move || controls.attack.store(Db::new(12.0)))
    });
}

#[test]
fn a_dynamic_eq_threshold_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(7, || {
        let (node, controls) = DynamicEq::new(ChannelMap::MONO, Key::Own, DynamicMode::Downward);
        controls.attack.store(quick());
        controls.release.store(quick());
        (node, move || controls.threshold.store(Db::new(-60.0)))
    });
}

#[test]
fn an_envelope_filter_base_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(5, || {
        let (node, controls) = EnvelopeFilter::new(ChannelMap::MONO, FilterResponse::LowPass);
        controls.attack.store(quick());
        controls.release.store(quick());
        (node, move || controls.base.store(Hz::new(6_000.0)))
    });
}

#[test]
fn a_multiband_makeup_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(1 + 2 * 5, || {
        let (node, controls) = Multiband::new(ChannelMap::MONO, &[Hz::new(1_000.0)]);
        for band in &controls.bands {
            band.attack.store(quick());
            band.release.store(quick());
        }
        (node, move || controls.bands[0].makeup.store(Db::new(12.0)))
    });
}

#[test]
fn a_multiband_split_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(1 + 2 * 5, || {
        let (node, controls) = Multiband::new(ChannelMap::MONO, &[Hz::new(500.0)]);
        for band in &controls.bands {
            band.attack.store(quick());
            band.release.store(quick());
        }
        (node, move || controls.splits[0].store(Hz::new(5_000.0)))
    });
}
