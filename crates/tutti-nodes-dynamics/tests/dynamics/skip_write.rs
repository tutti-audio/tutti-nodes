//! A cell written while a dynamics node is skipped wakes it, and the node plays as the same node
//! called through the silence does, bit for bit.

use tutti_buffers::{ChannelMap, MaxBlock};
use tutti_graph_contract::{
    Change, Gap, Instance, Shape, Source, change_while_skipped_is_heard, every_change_wakes,
};
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_dynamics::{
    BandControls, Brickwall, BrickwallControls, Compressor, CompressorControls, Detection,
    DynamicEq, DynamicEqControls, DynamicMode, EnvelopeFilter, EnvelopeFilterControls, Expander,
    ExpanderControls, FilterResponse, Gate, GateControls, Key, Leveller, LevellerControls, Limiter,
    LimiterControls, Lookahead, Multiband, MultibandControls, TransientControls, TransientShaper,
    TransientTime, TransientTimes, UpwardCompressor, UpwardControls, UpwardExpander,
};
use tutti_param::{Param, ParamValue};
use tutti_units::{CompressionRatio, Db, Hz, Q, Samples, Seconds, Semitones};

/// The blocks of silence, longer than the tail of every node here and the hundred blocks that
/// follow the write.
const SILENT: usize = 1_500;

fn heard_over<N: Node<f64> + 'static, W: FnOnce() + 'static>(
    controls: usize,
    script: Gap,
    mut make: impl FnMut() -> (N, W),
) {
    change_while_skipped_is_heard(
        || {
            let (node, write) = make();
            (Instance::new(node), write)
        },
        Shape::new(1, controls),
        RenderConfig::default(),
        script,
        0.0,
    )
    .unwrap();
}

/// Every cell of the node `make` gives, with a write for each, wakes it: `controls` cells with a
/// control input and `settings` without.
fn cells<N: Node<f64> + 'static>(
    controls: usize,
    settings: usize,
    script: Gap,
    make: impl FnMut() -> (N, Vec<Change>),
) {
    cells_playing(controls, settings, script, Source::Noise(0.5), make);
}

/// [`cells`] of a node that hears `sound` where the script plays.
fn cells_playing<N: Node<f64> + 'static>(
    controls: usize,
    settings: usize,
    script: Gap,
    sound: Source,
    make: impl FnMut() -> (N, Vec<Change>),
) {
    cells_at(
        RenderConfig::default(),
        controls,
        settings,
        script,
        sound,
        make,
    );
}

/// [`cells_playing`] in a graph of `config`.
fn cells_at<N: Node<f64> + 'static>(
    config: RenderConfig,
    controls: usize,
    settings: usize,
    script: Gap,
    sound: Source,
    mut make: impl FnMut() -> (N, Vec<Change>),
) {
    every_change_wakes(
        || {
            let (node, writes) = make();
            (Instance::new(node).with_sound(0, sound), writes)
        },
        Shape::new(1, controls),
        settings,
        config,
        script,
        0.0,
    )
    .unwrap();
}

fn heard<N: Node<f64> + 'static, W: FnOnce() + 'static>(
    controls: usize,
    make: impl FnMut() -> (N, W),
) {
    heard_over(controls, Gap::new(SILENT), make);
}

/// A sine of 10 Hz at 48 kHz, half of full scale: it falls under a threshold and comes back over
/// it, which asks for a hold and a release.
const SWELL: Source = Source::Tone {
    amplitude: 0.5,
    cycles: 10.0 / 48_000.0,
};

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
    let script = Gap::new(4_000).with_after(600);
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
fn cell_write<T: ParamValue + 'static>(name: &'static str, cell: Param<T>, value: T) -> Change {
    Change::new(name, move || cell.store(value))
}

fn ratio(value: f64) -> CompressionRatio {
    CompressionRatio::new(value).unwrap()
}

#[test]
fn every_cell_of_the_compressor_wakes_it() {
    cells(5, 0, Gap::new(SILENT), || {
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
fn upward_writes(controls: UpwardControls) -> Vec<Change> {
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
    // No range: the silence is left alone, and the node is skipped once its tail has run.
    cells(6, 0, Gap::new(SILENT), || {
        let (node, controls) = UpwardCompressor::new(ChannelMap::MONO, Key::Own);
        controls.range.store(Db::new(0.0));
        // The threshold, the ratio and the times, the first four: the run below hears them.
        let writes = upward_writes(controls)
            .into_iter()
            .enumerate()
            .map(|(at, write)| {
                if at < 4 {
                    write.cannot_be_heard("a range of 0 dB lets no level move the gain")
                } else {
                    write
                }
            })
            .collect();
        (node, writes)
    });
    // With no range no other knob is heard.
    cells_playing(6, 0, Gap::new(SILENT), SWELL, || {
        let (node, controls) = UpwardCompressor::new(ChannelMap::MONO, Key::Own);
        controls.range.store(Db::new(12.0));
        (node, upward_writes(controls))
    });
}

#[test]
fn every_cell_of_the_upward_expander_wakes_it() {
    cells(6, 0, Gap::new(SILENT), || {
        let (node, controls) = UpwardExpander::new(ChannelMap::MONO, Key::Own);
        (node, upward_writes(controls))
    });
}

#[test]
fn every_cell_of_the_gate_wakes_it() {
    cells_playing(5, 0, Gap::new(SILENT), SWELL, || {
        let (node, controls) = Gate::new(ChannelMap::MONO, Key::Own);
        controls.threshold.store(Db::new(-12.0));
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
    cells_playing(6, 0, Gap::new(SILENT), SWELL, || {
        let (node, controls) = Expander::new(ChannelMap::MONO, Key::Own);
        controls.threshold.store(Db::new(-12.0));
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
    cells_playing(3, 0, Gap::new(SILENT), SWELL, || {
        let (node, controls) =
            Limiter::new(ChannelMap::MONO, Lookahead::DEFAULT, Detection::default());
        // Under the sound, so that it limits and has a release to make.
        controls.threshold.store(Db::new(-12.0));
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
    cells(1, 0, Gap::new(SILENT), || {
        let (node, controls) = Brickwall::new(ChannelMap::MONO);
        let BrickwallControls { ceiling } = controls;
        (node, vec![cell_write("ceiling", ceiling, Db::new(-18.0))])
    });
}

#[test]
fn every_cell_of_the_leveller_wakes_it() {
    // Loud noise is turned down and quiet noise raised, and a gate over the quiet noise holds the
    // gain where it is: each run asks for its own knobs. The quiet ones are in blocks long enough
    // for the leveller to read its loudness before the silence.
    let quiet = Gap::new(500).with_block(2_048).with_after(20);
    let long_blocks = RenderConfig::new(
        RenderConfig::DEFAULT_SAMPLE_RATE,
        MaxBlock::new(Samples::new(2_048)).unwrap(),
        RenderConfig::default().mode(),
    );
    let loud = Gap::new(4_000).with_after(600);
    // Each run's noise, gate and the knobs it hears.
    let runs: [(f64, Option<f64>, &[&str]); 3] = [
        (0.5, None, &["max_cut", "attack", "target", "max_boost"]),
        (0.01, None, &["gate", "release", "target", "max_boost"]),
        (0.01, Some(-30.0), &["gate"]),
    ];
    for (sound, gate_at, heard) in runs {
        let (script, config) = if sound > 0.1 {
            (loud, RenderConfig::default())
        } else {
            (quiet, long_blocks)
        };
        cells_at(config, 6, 0, script, Source::Noise(sound), || {
            let (node, controls) = Leveller::new(ChannelMap::MONO);
            controls.attack.store(quick_time());
            // Quiet noise is raised slowly, so that the release is still at work at the silence.
            if sound > 0.1 {
                controls.release.store(quick_time());
            }
            if let Some(gate) = gate_at {
                controls.gate.store(Db::new(gate));
            }
            let LevellerControls {
                target,
                max_boost,
                max_cut,
                gate,
                attack,
                release,
            } = controls;
            // Under the quiet noise where the run starts with the gate over it, to open it.
            let opened = if gate_at.is_some() { -70.0 } else { -30.0 };
            let writes = [
                cell_write("max_cut", max_cut, Db::new(3.0)),
                cell_write("attack", attack, Seconds::new(0.004)),
                cell_write("gate", gate, Db::new(opened)),
                cell_write("release", release, Seconds::new(0.004)),
                cell_write("target", target, Db::new(-40.0)),
                cell_write("max_boost", max_boost, Db::new(3.0)),
            ];
            let names = [
                "max_cut",
                "attack",
                "gate",
                "release",
                "target",
                "max_boost",
            ];
            let writes = writes
                .into_iter()
                .zip(names)
                .map(|(write, name)| {
                    if heard.contains(&name) {
                        write
                    } else {
                        write.cannot_be_heard("another run's noise and gate ask for this knob")
                    }
                })
                .collect();
            (node, writes)
        });
    }
}

#[test]
fn every_cell_of_the_transient_shaper_wakes_it() {
    cells(2, 0, Gap::new(SILENT), || {
        // A slow time shorter than the default's 30 ms, with which the node comes to rest again
        // within the blocks the check allows.
        let time = |seconds| TransientTime::new(Seconds::new(seconds)).expect("a time");
        let times = TransientTimes::new(time(0.001), time(0.01)).expect("the fast one shorter");
        let (node, controls) = TransientShaper::new(ChannelMap::MONO, times);
        let TransientControls { attack, sustain } = controls;
        let writes = vec![
            cell_write("attack", attack, Db::new(12.0)),
            cell_write("sustain", sustain, Db::new(-12.0)),
        ];
        (node, writes)
    });
}

fn every_cell_of_a_dynamic_eq_wakes(mode: DynamicMode, silent: usize) {
    // A downward band hears the noise. An upward one is heard to attack where a level falls under
    // its threshold and comes back.
    let sound = match mode {
        DynamicMode::Downward => Source::Noise(0.5),
        _ => SWELL,
    };
    cells_playing(7, 0, Gap::new(silent), sound, || {
        let (node, controls) = DynamicEq::new(ChannelMap::MONO, Key::Own, mode);
        if mode != DynamicMode::Downward {
            controls.threshold.store(Db::new(-24.0));
        }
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
            // A downward band cuts the noise by under 6 dB, so no range over that is heard. An
            // upward one comes to rest in time from a range of 3 dB.
            cell_write(
                "range",
                range,
                Db::new(if mode == DynamicMode::Downward {
                    0.0
                } else {
                    3.0
                }),
            ),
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
    cells(5, 0, Gap::new(SILENT), || {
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
    cells(1 + 2 * 5, 4, Gap::new(SILENT), || {
        let (node, controls) = Multiband::new(ChannelMap::MONO, &[Hz::new(500.0)]);
        let MultibandControls { splits, bands } = controls;
        let mut writes: Vec<Change> = splits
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
