//! Idle: a node reports it once its ring-out is over, and not before; the hysteresis stage never
//! does.

use crate::support::{Kind, node, node_moved_every};
use tutti_buffers::{ChannelCount, ChannelMap};
use tutti_dsp_fir::OversamplingFactor;
use tutti_dsp_nonlinear::{Curve, TubeStage, Waveshape};
use tutti_graph_contract::{InputBlock, Instance, Source, idle_is_honest};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_contract::rendered_every_block;
use tutti_nodes_distortion::{BitCrusher, ClipperDrive, DiodeClipper, Waveshaper};
use tutti_units::{Db, HoldFactor, Hz, SampleRate, Samples, Tail};

const BLOCK: usize = 64;

/// `loud` blocks of `signal`, then `silent` blocks of silence on every input.
fn script(loud: usize, signal: Source, silent: usize) -> Vec<InputBlock> {
    let mut steps = vec![InputBlock::new(BLOCK, signal, Source::Silence); loud];
    steps.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, Source::Silence);
        silent
    ]);
    steps
}

/// The outputs of `make` over `steps` as the renderer calls it, the blocks it skipped, and the
/// largest sample the node would have written in them had it been called.
fn skipped_and_dropped(
    make: impl Fn() -> Instance<f64>,
    kind: Kind,
    steps: &[InputBlock],
) -> (usize, f64) {
    let config = RenderConfig::default();
    let rendered = render_honouring_idle(make(), kind.shape(), config, steps);
    let full = rendered_every_block(make(), kind.shape(), config, steps);
    let left_out = full[steps.len() - rendered.skipped..]
        .iter()
        .flatten()
        .fold(0.0f64, |peak, y| peak.max(y.abs()));
    (rendered.skipped, left_out)
}

fn waveshaper(shape: Waveshape, factor: Option<OversamplingFactor>) -> impl Fn() -> Instance<f64> {
    move || {
        let (node, controls) = Waveshaper::<f64>::new(ChannelMap::MONO, shape, factor);
        controls.drive.store(tutti_units::Drive::new(4.0));
        Instance::new(node)
    }
}

#[test]
fn a_memoryless_waveshaper_reports_idle_in_the_first_silent_block() {
    let kind = Kind::Shaper(Waveshape::new(Curve::Tanh));
    let make = waveshaper(Waveshape::new(Curve::Tanh), None);
    let rendered = render_honouring_idle(
        make(),
        kind.shape(),
        RenderConfig::default(),
        &script(2, Source::Noise(0.5), 8),
    );
    // The report is one call, and the seven blocks after it are skipped.
    assert_eq!((rendered.reported, rendered.skipped), (1, 7));
}

#[test]
fn an_oversampled_waveshaper_reports_idle_after_the_ring_of_its_half_bands() {
    // An impulse in the first block rings for twice the 65 frames of delay of the half-band
    // cascade and what the first order of antialiasing adds: the latency, which is those 65, and
    // then the tail. Three silent blocks cover the two, and the fourth is the first skipped.
    let shape = Waveshape::new(Curve::Tanh).with_first_order_antialiasing();
    let kind = Kind::Shaper(shape);
    let (skipped, left_out) = skipped_and_dropped(
        waveshaper(shape, Some(OversamplingFactor::X2)),
        kind,
        &script(1, Source::Impulse(0), 10),
    );
    assert_eq!(skipped, 7);
    assert!(left_out < 1e-6, "the node left out a ring of {left_out}");
}

#[test]
fn a_clipper_reports_idle_when_its_ring_is_120_db_down_and_not_before() {
    // A cutoff of 100 Hz rings for a few hundred frames after a step to the knee.
    let make = || {
        let (node, controls) = DiodeClipper::<f64>::new(ChannelMap::MONO, None);
        controls.cutoff.store(Hz::new(100.0));
        controls
            .drive
            .store(ClipperDrive::new(Db::new(12.0)).unwrap());
        Instance::new(node)
    };
    let steps = vec![
        InputBlock::new(480, Source::Constant(1.0), Source::Silence),
        InputBlock::new(480, Source::Constant(1.0), Source::Silence),
    ]
    .into_iter()
    .chain(vec![
        InputBlock::new(480, Source::Silence, Source::Silence);
        40
    ])
    .collect::<Vec<_>>();
    let (skipped, left_out) = skipped_and_dropped(make, Kind::Clipper, &steps);
    assert!(skipped > 0 && skipped < 40, "{skipped} blocks skipped");
    assert!(left_out < 1e-6, "the node left out a ring of {left_out}");
}

#[test]
fn the_tube_stage_reports_idle_once_its_coupling_capacitor_has_rung_out() {
    // The 10 Hz high-pass of the coupling is the only state with a ring: the dsp counts it to 120 dB
    // down, and the silent blocks after it are skipped.
    let tail =
        match TubeStage::<f64>::new(ChannelCount::MONO, SampleRate::HZ_48000, Samples::new(16))
            .tail(Db::new(-120.0))
        {
            Tail::Finite(frames) => frames.get(),
            other => panic!("the tail is {other:?}"),
        };
    let silent = 400;
    let rendered = render_honouring_idle(
        node::<f64>(Kind::Tube, ChannelMap::MONO, None, false),
        Kind::Tube.shape(),
        RenderConfig::default(),
        &script(2, Source::Noise(0.5), silent),
    );
    assert_eq!(rendered.reported, 1, "one call reports");
    let want = silent - tail.div_ceil(BLOCK);
    assert!(
        (want - 1..=want + 1).contains(&rendered.skipped),
        "{} blocks skipped, want {want}",
        rendered.skipped
    );
}

#[test]
fn the_hysteresis_stage_never_reports_idle() {
    let rendered = render_honouring_idle(
        node::<f64>(Kind::Hysteresis, ChannelMap::MONO, None, false),
        Kind::Hysteresis.shape(),
        RenderConfig::default(),
        &script(2, Source::Noise(0.5), 400),
    );
    assert_eq!((rendered.reported, rendered.skipped), (0, 0));
}

#[test]
fn a_crusher_reports_idle_once_its_hold_has_passed() {
    // A hold of 1000 frames: the value captured at the last frame of sound is repeated for 1000
    // frames, so 15 silent blocks of 64 are not enough and the 16th reports.
    let (node, controls) = BitCrusher::<f64>::new(ChannelMap::MONO);
    controls.hold.store(HoldFactor::new(1_000.0).unwrap());
    let rendered = render_honouring_idle(
        Instance::new(node),
        Kind::Crusher.shape(),
        RenderConfig::default(),
        &script(2, Source::Noise(0.5), 30),
    );
    assert_eq!((rendered.reported, rendered.skipped), (1, 14));
}

/// Sound, a long silence on every input (the cells move during it), sound again, a burst on the
/// control inputs over a silent signal, silence, sound on the signal and on the control inputs.
fn long_script(silent: usize) -> Vec<InputBlock> {
    let step = |signal, control| InputBlock::new(BLOCK, signal, control);
    let mut script = vec![step(Source::Noise(0.5), Source::Silence); 3];
    script.extend(vec![step(Source::Silence, Source::Silence); silent]);
    script.extend(vec![step(Source::Noise(0.5), Source::Silence); 3]);
    script.extend(vec![step(Source::Silence, Source::Silence); silent]);
    script.extend(vec![step(Source::Silence, Source::Noise(0.5)); 4]);
    script.extend(vec![step(Source::Silence, Source::Silence); silent]);
    script.extend(vec![step(Source::Noise(0.5), Source::Noise(0.5)); 3]);
    script
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them_for_every_node() {
    let config = RenderConfig::default();
    let shapes = [
        Waveshape::new(Curve::Tanh),
        Waveshape::new(Curve::HardClip).with_first_order_antialiasing(),
    ];
    let mut kinds: Vec<Kind> = shapes.into_iter().map(Kind::Shaper).collect();
    kinds.extend([Kind::Clipper, Kind::Tube, Kind::Hysteresis, Kind::Crusher]);
    for kind in kinds {
        for factor in [None, Some(OversamplingFactor::X4)] {
            // The tube stage's coupling rings for 176 blocks of 64. A move that shortens a tail
            // starts the count again, so the cells move further apart than the longest ring-out.
            let (silent, every) = if matches!(kind, Kind::Tube) {
                (300, 200)
            } else {
                (120, 50)
            };
            let summary = idle_is_honest(
                || node_moved_every::<f32>(kind, ChannelMap::STEREO, factor, Some(every)),
                kind.shape(),
                config,
                &long_script(silent),
            )
            .unwrap();
            if matches!(kind, Kind::Hysteresis) {
                assert_eq!(summary.skipped, 0, "{kind:?}");
            } else {
                assert!(
                    summary.skipped > 100,
                    "{kind:?} at {factor:?}: {}",
                    summary.skipped
                );
            }
        }
    }
}

#[test]
fn a_clipper_turned_down_while_it_rings_goes_idle_after_the_ring_of_its_capacitor() {
    // A corner of 50 Hz is a time constant of 1 / (2 pi 50) s, 153 frames at 48 kHz, which leaves
    // 120 dB behind in ln(1e6) = 13.8 of them: 33 blocks of 64. The drive falls from 60 dB to 0 dB
    // at the last loud frame.
    let (node, controls) = DiodeClipper::<f64>::new(ChannelMap::MONO, None);
    controls.cutoff.store(Hz::new(50.0));
    controls
        .drive
        .store(ClipperDrive::new(Db::new(60.0)).unwrap());
    let drive = controls.drive.clone();
    let instance = Instance::new(node).with_tweak_at((8 * BLOCK) as u64, move || {
        drive.store(ClipperDrive::new(Db::new(0.0)).unwrap());
    });
    let steps = script(8, Source::Noise(0.5), 200);
    let rendered = render_honouring_idle(
        instance,
        Kind::Clipper.shape(),
        RenderConfig::default(),
        &steps,
    );
    let called = steps.len() - 8 - rendered.skipped;
    assert!(
        (30..=66).contains(&called),
        "{called} silent blocks before the node was skipped"
    );
}

/// A node to be made afresh.
type Make<'a> = &'a dyn Fn() -> Instance<f64>;

/// An oversampled node is late by its half-bands and rings as long again. Whatever the block, the
/// calls it skips hold nothing of the last sound. A full-scale impulse ends the first block, so
/// all of its ring is still to come.
#[test]
fn an_oversampled_node_keeps_the_end_of_its_sound_at_every_block_length() {
    let shape = Waveshape::new(Curve::Tanh);
    for factor in [OversamplingFactor::X2, OversamplingFactor::X8] {
        let clipper = move || {
            let (node, controls) = DiodeClipper::<f64>::new(ChannelMap::MONO, Some(factor));
            controls.cutoff.store(Hz::new(20_000.0));
            Instance::new(node)
        };
        for block in [1, 8, 64] {
            let last = Source::Impulse(block as u64 - 1);
            let mut steps = vec![InputBlock::new(block, last, Source::Silence)];
            steps.extend(vec![
                InputBlock::new(block, Source::Silence, Source::Silence);
                2_000 / block
            ]);
            let nodes: [(&str, Kind, Make); 2] = [
                (
                    "waveshaper",
                    Kind::Shaper(shape),
                    &waveshaper(shape, Some(factor)),
                ),
                ("clipper", Kind::Clipper, &clipper),
            ];
            for (name, kind, make) in nodes {
                let (skipped, left_out) = skipped_and_dropped(make, kind, &steps);
                let case = format!("{name} x{} in blocks of {block}", factor.get());
                assert!(skipped > 0, "{case} never rests");
                assert!(left_out < 1e-5, "{case} left out {left_out}");
            }
        }
    }
}
