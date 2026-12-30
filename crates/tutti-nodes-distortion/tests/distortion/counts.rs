//! The counts a skip must not lose: the position of the bit crusher in its hold and the chunks of
//! 16 frames the circuits are designed in are counted from frame 0 of the graph's outputs, over the
//! frames a node is not called for.
//!
//! A circuit's chunks show only while a cell ramps, so its cases write a cell after the frames that
//! were not called for.

use crate::support::Kind;
use tutti_buffers::{ChannelMap, MaxBlock};
use tutti_dsp_fir::OversamplingFactor;
use tutti_dsp_nonlinear::HysteresisMaterial;
use tutti_graph_contract::{
    InputBlock, Instance, Source, first_call_equals_silence_before, idle_is_honest,
};
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_distortion::{
    BitCrusher, ClipperDrive, DiodeClipper, Hysteresis, HysteresisDrive, TubeDrive, TubeStage,
};
use tutti_units::{BitDepth, Db, HoldFactor, Hz, SampleRate, Samples};

fn block_config(frames: usize) -> RenderConfig {
    RenderConfig::new(
        SampleRate::HZ_48000,
        MaxBlock::new(Samples::new(frames)).unwrap(),
        RenderMode::Realtime,
    )
}

/// Sound, `silent` frames of silence and sound, in blocks of `block` frames.
fn sound_silence_sound(block: usize, silent: usize) -> Vec<InputBlock> {
    let step = |signal| InputBlock::new(block, signal, Source::Silence);
    let mut script = vec![step(Source::Noise(0.5)); 12];
    script.extend(vec![step(Source::Silence); silent.div_ceil(block)]);
    script.extend(vec![step(Source::Noise(0.5)); 12]);
    script
}

fn crusher_of_hold(hold: f64) -> Instance<f64> {
    let (node, controls) = BitCrusher::<f64>::new(ChannelMap::MONO);
    controls.hold.store(HoldFactor::new(hold).unwrap());
    Instance::new(node)
}

/// No oversampling, and a factor at which the runner counts two frames for each of the graph's.
const FACTORS: [Option<OversamplingFactor>; 2] = [None, Some(OversamplingFactor::X2)];

/// A mono f64 circuit of `kind` whose cells move at graph frame `write`.
fn circuit_written_at(kind: Kind, factor: Option<OversamplingFactor>, write: u64) -> Instance<f64> {
    match kind {
        Kind::Clipper => {
            let (node, controls) = DiodeClipper::<f64>::new(ChannelMap::MONO, factor);
            Instance::new(node).with_tweak_at(write, move || {
                controls.cutoff.store(Hz::new(500.0));
                controls
                    .drive
                    .store(ClipperDrive::new(Db::new(30.0)).unwrap());
            })
        }
        Kind::Tube => {
            let (node, controls) = TubeStage::<f64>::new(ChannelMap::MONO, factor);
            Instance::new(node).with_tweak_at(write, move || {
                controls.drive.store(TubeDrive::new(Db::new(24.0)).unwrap())
            })
        }
        Kind::Hysteresis => {
            let (node, controls) =
                Hysteresis::<f64>::new(ChannelMap::MONO, HysteresisMaterial::default(), factor);
            Instance::new(node).with_tweak_at(write, move || {
                controls
                    .drive
                    .store(HysteresisDrive::new(Db::new(0.0)).unwrap())
            })
        }
        Kind::Shaper(_) | Kind::Crusher => unreachable!("{kind:?} is not a circuit"),
    }
}

/// The hysteresis stage has no case: it never reports idle, so it is never skipped.
#[test]
fn a_skipped_circuit_ramps_on_the_chunks_of_one_called_through_the_silence() {
    // Longer than the ring-out of the tube stage's coupling capacitor.
    const SILENT: usize = 15_000;
    for block in [17, 61] {
        let resumed = (12 + SILENT.div_ceil(block)) * block;
        for kind in [Kind::Clipper, Kind::Tube] {
            for factor in FACTORS {
                let summary = idle_is_honest(
                    || circuit_written_at(kind, factor, resumed as u64 + 100),
                    kind.shape(),
                    block_config(block),
                    &sound_silence_sound(block, SILENT),
                )
                .unwrap();
                assert!(
                    summary.skipped > 0,
                    "{kind:?} at {factor:?}, blocks of {block}"
                );
            }
        }
    }
}

#[test]
fn a_circuit_first_called_late_plays_as_one_called_from_the_start() {
    for block in [17, 61] {
        for first in [3, 1_003] {
            for kind in [Kind::Clipper, Kind::Tube, Kind::Hysteresis] {
                for factor in FACTORS {
                    first_call_equals_silence_before(
                        || circuit_written_at(kind, factor, first + 100),
                        kind.shape(),
                        block_config(block),
                        tutti_units::Frame::new(first),
                    )
                    .unwrap();
                }
            }
        }
    }
}

#[test]
fn a_skipped_crusher_captures_on_the_frames_of_one_called_through_the_silence() {
    for block in [17, 61] {
        for hold in [3.0, 7.0] {
            let summary = idle_is_honest(
                || crusher_of_hold(hold),
                Kind::Crusher.shape(),
                block_config(block),
                &sound_silence_sound(block, 500),
            )
            .unwrap();
            assert!(summary.skipped > 0, "blocks of {block}, hold {hold}");
        }
    }
}

#[test]
fn a_crusher_first_called_late_plays_as_one_called_from_the_start() {
    for block in [17, 61] {
        for first in [3, 1_003] {
            first_call_equals_silence_before(
                || crusher_of_hold(7.0),
                Kind::Crusher.shape(),
                block_config(block),
                tutti_units::Frame::new(first),
            )
            .unwrap();
        }
    }
}

#[test]
fn a_hold_written_while_skipped_counts_from_the_frame_the_node_reads_it() {
    // A hold of 1 reports idle in the first silent block, which ends at frame 192, and captures on
    // every frame up to the write. A hold of 3 written at frame 320, a point of the grid, wakes the
    // node: the frames skipped count at the hold of 1, so the last capture is frame 319 and the
    // next ones are frame 322 and every third after it. At 8 bits a level is a step of 1/128.
    let make = || {
        let (node, controls) = BitCrusher::<f64>::new(ChannelMap::MONO);
        controls.bits.store(BitDepth::new(8.0).unwrap());
        controls.hold.store(HoldFactor::new(1.0).unwrap());
        Instance::new(node).with_tweak_at(320, move || {
            controls.hold.store(HoldFactor::new(3.0).unwrap());
        })
    };
    let noise = Source::Noise(0.5);
    let step = |signal| InputBlock::new(64, signal, Source::Silence);
    let mut script = vec![step(noise); 2];
    script.extend(vec![step(Source::Silence); 8]);
    script.extend(vec![step(noise); 2]);
    let rendered = render_honouring_idle(
        make(),
        Kind::Crusher.shape(),
        RenderConfig::default(),
        &script,
    );
    // Blocks 3 and 4 before the write and 6 to 9 after it: block 5 is the call the write wakes.
    assert_eq!(rendered.skipped, 6);
    let resumed = 10 * 64;
    for (block, out) in rendered.blocks.iter().enumerate().skip(10) {
        for (n, &y) in out.iter().enumerate() {
            let frame = block * 64 + n;
            let captured = frame - (frame - 319) % 3;
            let x = if captured < resumed {
                0.0
            } else {
                noise.sample_at(0, 0, captured as u64)
            };
            assert_eq!(y, (x * 128.0).round_ties_even() / 128.0, "frame {frame}");
        }
    }
}
