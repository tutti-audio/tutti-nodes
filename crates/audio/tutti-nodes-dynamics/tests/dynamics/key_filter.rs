//! The key filter on the gate, the expander and the upward nodes: a key the filter removes does to
//! each what a silent key does.

use tutti_buffers::ChannelMap;
use tutti_nodes_contract::{Instance, Shape, Source, Step, played};
use tutti_nodes_dynamics::{Expander, Gate, Key, KeyFilterKind, UpwardCompressor, UpwardExpander};
use tutti_units::{CompressionRatio, Db, Hz, Seconds};

use crate::support::every_check;

/// The key: a sine of 100 Hz at 48 kHz, which a high-pass at 5 kHz takes 68 dB down.
const KEY: f64 = 100.0 / 48_000.0;

/// The level of the signal.
const SIGNAL: f64 = 0.1;

/// The last 4800 samples of `node` over a constant signal and the 100 Hz key, with `controls`
/// control inputs.
fn played_keyed(node: Instance<f64>, controls: usize) -> Vec<f64> {
    let step =
        Step::new(480, Source::Constant(SIGNAL), Source::Silence).with_signal(1, Source::Sine(KEY));
    let shape = Shape {
        signals: 2,
        controls,
    };
    let out = played(node, shape, &vec![step; 20]);
    out[out.len() - 4800..].to_vec()
}

fn lowest_and_highest(out: &[f64]) -> (f64, f64) {
    out.iter()
        .fold((f64::MAX, f64::MIN), |(lo, hi), &x| (lo.min(x), hi.max(x)))
}

fn db(level: f64) -> f64 {
    SIGNAL * 10f64.powf(level / 20.0)
}

/// Every sample of a key filtered node at one level, which `want` names.
fn assert_all(out: &[f64], want: f64) {
    let (lowest, highest) = lowest_and_highest(out);
    assert!(
        (lowest - want).abs() <= 1e-9 && (highest - want).abs() <= 1e-9,
        "got {lowest} to {highest}, want {want}"
    );
}

#[test]
fn a_gate_with_a_high_passed_key_stays_closed_on_a_bass_note() {
    let make = |filter: bool| {
        let (node, controls) = Gate::<f64>::new(ChannelMap::MONO, Key::SideChain);
        controls.attack.store(Seconds::new(0.0));
        controls.release.store(Seconds::new(0.0));
        controls.hold.store(Seconds::new(0.0));
        controls.range.store(Db::new(-80.0));
        if filter {
            let (node, band) = node.with_key_filter(KeyFilterKind::HighPass);
            band.cutoff.store(Hz::new(5_000.0));
            (Instance::new(node), 7)
        } else {
            (Instance::new(node), 5)
        }
    };
    let (node, controls) = make(true);
    assert_all(&played_keyed(node, controls), db(-80.0));
    let (node, controls) = make(false);
    assert_eq!(lowest_and_highest(&played_keyed(node, controls)).1, SIGNAL);
}

#[test]
fn an_expander_with_a_high_passed_key_holds_its_range_on_a_bass_note() {
    let (node, controls) = Expander::<f64>::new(ChannelMap::MONO, Key::SideChain);
    controls.attack.store(Seconds::new(0.0));
    controls.release.store(Seconds::new(0.0));
    controls.hold.store(Seconds::new(0.0));
    controls.ratio.store(CompressionRatio::new(100.0).unwrap());
    controls.range.store(Db::new(-40.0));
    let (node, band) = node.with_key_filter(KeyFilterKind::HighPass);
    band.cutoff.store(Hz::new(5_000.0));
    assert_all(&played_keyed(Instance::new(node), 8), db(-40.0));
}

#[test]
fn an_upward_compressor_with_a_high_passed_key_lifts_by_its_range_on_a_bass_note() {
    let (node, controls) = UpwardCompressor::<f64>::new(ChannelMap::MONO, Key::SideChain);
    controls.attack.store(Seconds::new(0.0));
    controls.release.store(Seconds::new(0.0));
    // 68 dB down is 28 dB under the threshold of -40 dB: 2:1 asks for 14 dB, and the range is 12.
    let (node, band) = node.with_key_filter(KeyFilterKind::HighPass);
    band.cutoff.store(Hz::new(5_000.0));
    assert_all(&played_keyed(Instance::new(node), 8), db(12.0));
}

#[test]
fn an_upward_expander_with_a_high_passed_key_leaves_the_signal_on_a_bass_note() {
    let make = |filter: bool| {
        let (node, controls) = UpwardExpander::<f64>::new(ChannelMap::MONO, Key::SideChain);
        controls.attack.store(Seconds::new(0.0));
        controls.release.store(Seconds::new(0.0));
        if filter {
            let (node, band) = node.with_key_filter(KeyFilterKind::HighPass);
            band.cutoff.store(Hz::new(5_000.0));
            (Instance::new(node), 8)
        } else {
            (Instance::new(node), 6)
        }
    };
    let (node, controls) = make(true);
    assert_all(&played_keyed(node, controls), SIGNAL);
    let (node, controls) = make(false);
    assert!(lowest_and_highest(&played_keyed(node, controls)).1 > db(11.0));
}

#[test]
fn the_gate_and_the_upward_nodes_pass_the_checks_with_a_filtered_key() {
    let shape = |controls| Shape {
        signals: 2,
        controls,
    };
    every_check::<f32>(
        || {
            let (node, _) = Gate::<f32>::new(ChannelMap::STEREO, Key::SideChain);
            Instance::new(node.with_key_filter(KeyFilterKind::HighPass).0)
        },
        shape(7),
    );
    every_check::<f64>(
        || {
            let (node, _) = Expander::<f64>::new(ChannelMap::MONO, Key::SideChain);
            Instance::new(node.with_key_filter(KeyFilterKind::BandPass).0)
        },
        shape(8),
    );
    every_check::<f32>(
        || {
            let (node, _) = UpwardCompressor::<f32>::new(ChannelMap::MONO, Key::SideChain);
            Instance::new(node.with_key_filter(KeyFilterKind::HighPass).0)
        },
        shape(8),
    );
    every_check::<f64>(
        || {
            let (node, _) = UpwardExpander::<f64>::new(ChannelMap::STEREO, Key::SideChain);
            Instance::new(node.with_key_filter(KeyFilterKind::BandPass).0)
        },
        shape(8),
    );
}
