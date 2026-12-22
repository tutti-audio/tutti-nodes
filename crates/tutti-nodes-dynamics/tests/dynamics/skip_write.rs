//! A cell written while a dynamics node is skipped wakes it, and the node plays as the same node
//! called through the silence does, bit for bit.

use tutti_buffers::ChannelMap;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{
    CellWrite, Instance, Shape, SkipWrite, every_cell_wakes, write_while_skipped_is_heard,
};
use tutti_nodes_dynamics::{
    BandControls, Brickwall, BrickwallControls, Compressor, CompressorControls, Detection,
    DynamicEq, DynamicEqControls, DynamicMode, EnvelopeFilter, EnvelopeFilterControls, Expander,
    ExpanderControls, FilterResponse, Gate, GateControls, Key, Leveller, LevellerControls, Limiter,
    LimiterControls, Lookahead, Multiband, MultibandControls, TransientControls, TransientShaper,
    TransientTimes, UpwardCompressor, UpwardControls, UpwardExpander,
};
use tutti_param::{Param, ParamValue};
use tutti_units::{CompressionRatio, Db, Hz, Q, Seconds, Semitones};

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
        0.0,
    );
}

/// Every cell of the node `make` gives, with a write for each, wakes it: `controls` cells with a
/// control input and `settings` without.
fn cells<N: Node<f64> + 'static>(
    controls: usize,
    settings: usize,
    script: SkipWrite,
    mut make: impl FnMut() -> (N, Vec<CellWrite>),
) {
    every_cell_wakes(
        || {
            let (node, writes) = make();
            (Instance::new(node), writes)
        },
        Shape {
            signals: 1,
            controls,
        },
        settings,
        RenderConfig::default(),
        script,
        0.0,
    );
}

fn heard<N: Node<f64> + 'static, W: FnOnce() + 'static>(
    controls: usize,
    make: impl FnMut() -> (N, W),
) {
    heard_over(controls, SkipWrite::new(SILENT), make);
}

/// Times of 2 ms, so that a node rings out in the silence.
fn quick_time() -> Seconds {
    Seconds::new(0.002)
}

#[test]
fn a_compressor_makeup_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(5, || {
        let (node, controls) = Compressor::new(ChannelMap::MONO, Key::Own);
        controls.attack.store(quick_time());
        controls.release.store(quick_time());
        (node, move || controls.makeup.store(Db::new(6.0)))
    });
}

#[test]
fn an_upward_compressor_makeup_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(6, || {
        let (node, controls) = UpwardCompressor::new(ChannelMap::MONO, Key::Own);
        controls.attack.store(quick_time());
        controls.release.store(quick_time());
        // No range: the silence is left alone, and the node is skipped once its tail has run.
        controls.range.store(Db::new(0.0));
        (node, move || controls.makeup.store(Db::new(6.0)))
    });
}

#[test]
fn an_upward_expander_makeup_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(6, || {
        let (node, controls) = UpwardExpander::new(ChannelMap::MONO, Key::Own);
        controls.attack.store(quick_time());
        controls.release.store(quick_time());
        (node, move || controls.makeup.store(Db::new(6.0)))
    });
}

#[test]
fn a_gate_threshold_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(5, || {
        let (node, controls) = Gate::new(ChannelMap::MONO, Key::Own);
        controls.release.store(quick_time());
        (node, move || controls.threshold.store(Db::new(12.0)))
    });
}

#[test]
fn an_expander_threshold_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(6, || {
        let (node, controls) = Expander::new(ChannelMap::MONO, Key::Own);
        controls.release.store(quick_time());
        (node, move || controls.threshold.store(Db::new(12.0)))
    });
}

#[test]
fn a_limiter_ceiling_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(3, || {
        let (node, controls) =
            Limiter::new(ChannelMap::MONO, Lookahead::DEFAULT, Detection::default());
        controls.release.store(quick_time());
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
        controls.attack.store(quick_time());
        controls.release.store(quick_time());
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
        controls.attack.store(quick_time());
        controls.release.store(quick_time());
        (node, move || controls.threshold.store(Db::new(-60.0)))
    });
}

#[test]
fn an_envelope_filter_base_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(5, || {
        let (node, controls) = EnvelopeFilter::new(ChannelMap::MONO, FilterResponse::LowPass);
        controls.attack.store(quick_time());
        controls.release.store(quick_time());
        (node, move || controls.base.store(Hz::new(6_000.0)))
    });
}

#[test]
fn a_multiband_makeup_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(1 + 2 * 5, || {
        let (node, controls) = Multiband::new(ChannelMap::MONO, &[Hz::new(1_000.0)]);
        for band in &controls.bands {
            band.attack.store(quick_time());
            band.release.store(quick_time());
        }
        (node, move || controls.bands[0].makeup.store(Db::new(12.0)))
    });
}

#[test]
fn a_multiband_split_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(1 + 2 * 5, || {
        let (node, controls) = Multiband::new(ChannelMap::MONO, &[Hz::new(500.0)]);
        for band in &controls.bands {
            band.attack.store(quick_time());
            band.release.store(quick_time());
        }
        (node, move || controls.splits[0].store(Hz::new(5_000.0)))
    });
}

/// The write of `value` to `cell`, as the cell `name`.
fn cell_write<T: ParamValue + 'static>(name: &'static str, cell: Param<T>, value: T) -> CellWrite {
    CellWrite::new(name, move || cell.store(value))
}

fn ratio(value: f64) -> CompressionRatio {
    CompressionRatio::new(value).unwrap()
}

#[test]
fn every_cell_of_the_compressor_wakes_it() {
    cells(5, 0, SkipWrite::new(SILENT), || {
        let (node, controls) = Compressor::new(ChannelMap::MONO, Key::Own);
        controls.attack.store(quick_time());
        controls.release.store(quick_time());
        let CompressorControls {
            threshold,
            ratio: slope,
            attack,
            release,
            makeup,
        } = controls;
        let writes = vec![
            cell_write("threshold", threshold, Db::new(-30.0)),
            cell_write("ratio", slope, ratio(8.0)),
            cell_write("attack", attack, Seconds::new(0.004)),
            cell_write("release", release, Seconds::new(0.004)),
            cell_write("makeup", makeup, Db::new(6.0)),
        ];
        (node, writes)
    });
}

/// The writes of every cell of an upward node whose times are quick.
fn upward_writes(controls: UpwardControls) -> Vec<CellWrite> {
    controls.attack.store(quick_time());
    controls.release.store(quick_time());
    let UpwardControls {
        threshold,
        ratio: slope,
        attack,
        release,
        makeup,
        range,
    } = controls;
    vec![
        cell_write("threshold", threshold, Db::new(-30.0)),
        cell_write("ratio", slope, ratio(8.0)),
        cell_write("attack", attack, Seconds::new(0.004)),
        cell_write("release", release, Seconds::new(0.004)),
        cell_write("makeup", makeup, Db::new(6.0)),
        cell_write("range", range, Db::new(3.0)),
    ]
}

#[test]
fn every_cell_of_the_upward_compressor_wakes_it() {
    cells(6, 0, SkipWrite::new(SILENT), || {
        let (node, controls) = UpwardCompressor::new(ChannelMap::MONO, Key::Own);
        // No range: the silence is left alone, and the node is skipped once its tail has run.
        controls.range.store(Db::new(0.0));
        (node, upward_writes(controls))
    });
}

#[test]
fn every_cell_of_the_upward_expander_wakes_it() {
    cells(6, 0, SkipWrite::new(SILENT), || {
        let (node, controls) = UpwardExpander::new(ChannelMap::MONO, Key::Own);
        (node, upward_writes(controls))
    });
}

#[test]
fn every_cell_of_the_gate_wakes_it() {
    cells(5, 0, SkipWrite::new(SILENT), || {
        let (node, controls) = Gate::new(ChannelMap::MONO, Key::Own);
        controls.release.store(quick_time());
        let GateControls {
            threshold,
            attack,
            release,
            hold,
            range,
        } = controls;
        let writes = vec![
            cell_write("threshold", threshold, Db::new(12.0)),
            cell_write("attack", attack, Seconds::new(0.004)),
            cell_write("release", release, Seconds::new(0.004)),
            cell_write("hold", hold, Seconds::new(0.004)),
            cell_write("range", range, Db::new(-20.0)),
        ];
        (node, writes)
    });
}

#[test]
fn every_cell_of_the_expander_wakes_it() {
    cells(6, 0, SkipWrite::new(SILENT), || {
        let (node, controls) = Expander::new(ChannelMap::MONO, Key::Own);
        controls.release.store(quick_time());
        let ExpanderControls {
            threshold,
            ratio: slope,
            attack,
            release,
            hold,
            range,
        } = controls;
        let writes = vec![
            cell_write("threshold", threshold, Db::new(12.0)),
            cell_write("ratio", slope, ratio(8.0)),
            cell_write("attack", attack, Seconds::new(0.004)),
            cell_write("release", release, Seconds::new(0.004)),
            cell_write("hold", hold, Seconds::new(0.004)),
            cell_write("range", range, Db::new(-20.0)),
        ];
        (node, writes)
    });
}

#[test]
fn every_cell_of_the_limiter_wakes_it() {
    cells(3, 0, SkipWrite::new(SILENT), || {
        let (node, controls) =
            Limiter::new(ChannelMap::MONO, Lookahead::DEFAULT, Detection::default());
        controls.release.store(quick_time());
        let LimiterControls {
            threshold,
            ceiling,
            release,
        } = controls;
        let writes = vec![
            cell_write("threshold", threshold, Db::new(-20.0)),
            cell_write("ceiling", ceiling, Db::new(-18.0)),
            cell_write("release", release, Seconds::new(0.004)),
        ];
        (node, writes)
    });
}

#[test]
fn every_cell_of_the_brickwall_wakes_it() {
    cells(1, 0, SkipWrite::new(SILENT), || {
        let (node, controls) = Brickwall::new(ChannelMap::MONO);
        let BrickwallControls { ceiling } = controls;
        (node, vec![cell_write("ceiling", ceiling, Db::new(-18.0))])
    });
}

#[test]
fn every_cell_of_the_leveller_wakes_it() {
    let script = SkipWrite {
        after: 600,
        ..SkipWrite::new(4_000)
    };
    cells(6, 0, script, || {
        let (node, controls) = Leveller::new(ChannelMap::MONO);
        controls.attack.store(quick_time());
        controls.release.store(quick_time());
        let LevellerControls {
            target,
            max_boost,
            max_cut,
            gate,
            attack,
            release,
        } = controls;
        let writes = vec![
            cell_write("target", target, Db::new(-40.0)),
            cell_write("max_boost", max_boost, Db::new(3.0)),
            cell_write("max_cut", max_cut, Db::new(3.0)),
            cell_write("gate", gate, Db::new(-30.0)),
            cell_write("attack", attack, Seconds::new(0.004)),
            cell_write("release", release, Seconds::new(0.004)),
        ];
        (node, writes)
    });
}

#[test]
fn every_cell_of_the_transient_shaper_wakes_it() {
    cells(2, 0, SkipWrite::new(SILENT), || {
        let (node, controls) = TransientShaper::new(ChannelMap::MONO, TransientTimes::default());
        let TransientControls { attack, sustain } = controls;
        let writes = vec![
            cell_write("attack", attack, Db::new(12.0)),
            cell_write("sustain", sustain, Db::new(-12.0)),
        ];
        (node, writes)
    });
}

fn every_cell_of_a_dynamic_eq_wakes(mode: DynamicMode, silent: usize) {
    cells(7, 0, SkipWrite::new(silent), || {
        let (node, controls) = DynamicEq::new(ChannelMap::MONO, Key::Own, mode);
        controls.attack.store(quick_time());
        controls.release.store(quick_time());
        let DynamicEqControls {
            centre,
            quality,
            threshold,
            ratio: slope,
            attack,
            release,
            range,
        } = controls;
        let writes = vec![
            cell_write("centre", centre, Hz::new(3_000.0)),
            cell_write("quality", quality, Q::new(2.0).unwrap()),
            cell_write("threshold", threshold, Db::new(-60.0)),
            cell_write("ratio", slope, ratio(8.0)),
            cell_write("attack", attack, Seconds::new(0.004)),
            cell_write("release", release, Seconds::new(0.004)),
            cell_write("range", range, Db::new(3.0)),
        ];
        (node, writes)
    });
}

#[test]
fn every_cell_of_the_dynamic_eq_wakes_it() {
    every_cell_of_a_dynamic_eq_wakes(DynamicMode::Downward, SILENT);
}

/// An upward band lifts silence: what is written while it is skipped moves where it rests.
#[test]
fn every_cell_of_an_upward_dynamic_eq_wakes_it() {
    // Its movement comes to rest at the smallest figures a float holds, long past its tail.
    every_cell_of_a_dynamic_eq_wakes(DynamicMode::Upward, 8_000);
}

#[test]
fn every_cell_of_the_envelope_filter_wakes_it() {
    cells(5, 0, SkipWrite::new(SILENT), || {
        let (node, controls) = EnvelopeFilter::new(ChannelMap::MONO, FilterResponse::LowPass);
        controls.attack.store(quick_time());
        controls.release.store(quick_time());
        let EnvelopeFilterControls {
            base,
            depth,
            quality,
            attack,
            release,
        } = controls;
        let writes = vec![
            cell_write("base", base, Hz::new(6_000.0)),
            cell_write("depth", depth, Semitones::new(12.0 + 12.0)),
            cell_write("quality", quality, Q::new(2.0).unwrap()),
            cell_write("attack", attack, Seconds::new(0.004)),
            cell_write("release", release, Seconds::new(0.004)),
        ];
        (node, writes)
    });
}

#[test]
fn every_cell_of_the_multiband_wakes_it() {
    cells(1 + 2 * 5, 4, SkipWrite::new(SILENT), || {
        let (node, controls) = Multiband::new(ChannelMap::MONO, &[Hz::new(500.0)]);
        let MultibandControls { splits, bands } = controls;
        let mut writes: Vec<CellWrite> = splits
            .into_iter()
            .map(|split| cell_write("split", split, Hz::new(5_000.0)))
            .collect();
        for band in bands {
            band.attack.store(quick_time());
            band.release.store(quick_time());
            let BandControls {
                threshold,
                ratio: slope,
                attack,
                release,
                makeup,
                bypass,
                solo,
            } = band;
            writes.extend([
                cell_write("threshold", threshold, Db::new(-30.0)),
                cell_write("ratio", slope, ratio(8.0)),
                cell_write("attack", attack, Seconds::new(0.004)),
                cell_write("release", release, Seconds::new(0.004)),
                cell_write("makeup", makeup, Db::new(12.0)),
                cell_write("bypass", bypass, true),
                cell_write("solo", solo, true),
            ]);
        }
        (node, writes)
    });
}
