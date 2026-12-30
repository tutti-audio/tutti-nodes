//! Idle: the compressor reports it once the gain has eased back, and not before.

use crate::support::{OWN, SIDE_CHAIN, compressor};
use tutti_graph_contract::{InputBlock, Instance, Source, idle_is_honest};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_contract::rendered_every_block;
use tutti_nodes_dynamics::Key;
use tutti_units::{Db, Seconds};

const BLOCK: usize = 64;

/// Sound, a long silence on every input, sound again, a burst on the control inputs over a
/// silent signal, silence, sound on the signal, the key and the control inputs. The silences are
/// longer than the release the contract's compressor moves through (5 ms at most).
pub(crate) fn idle_script(block: usize, key: Key) -> Vec<InputBlock> {
    let step = |signal, control| {
        let step = InputBlock::new(block, signal, control);
        if key == Key::SideChain {
            step.with_signal(1, signal)
        } else {
            step
        }
    };
    let mut script = vec![step(Source::Noise(0.5), Source::Silence); 3];
    script.extend(vec![step(Source::Silence, Source::Silence); 80]);
    script.extend(vec![step(Source::Noise(0.5), Source::Silence); 3]);
    script.extend(vec![step(Source::Silence, Source::Silence); 80]);
    script.extend(vec![step(Source::Silence, Source::Noise(0.5)); 4]);
    script.extend(vec![step(Source::Silence, Source::Silence); 80]);
    script.extend(vec![step(Source::Noise(0.5), Source::Noise(0.5)); 3]);
    script
}

fn script(loud: usize, silent: usize, key: Source, control: Source) -> Vec<InputBlock> {
    let mut script = vec![
        InputBlock::new(BLOCK, Source::Constant(0.5), Source::Silence)
            .with_signal(1, Source::Constant(0.5));
        loud
    ];
    script.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, control)
            .with_signal(1, key);
        silent
    ]);
    script
}

#[test]
fn the_compressor_is_skipped_once_its_gain_has_eased_back() {
    // The release of 100 ms, 4800 frames, takes about 66 000 frames to come within 120 dB of its
    // distance: 1030 blocks of 64. Silence is reported idle after that and not before.
    let (node, _) = compressor::<f64>(Key::Own);
    let rendered = render_honouring_idle(
        Instance::new(node),
        OWN,
        RenderConfig::default(),
        &script(8, 1_200, Source::Silence, Source::Silence),
    );
    assert!(
        rendered.skipped > 100 && rendered.skipped < 200,
        "{} blocks skipped",
        rendered.skipped
    );
    assert_eq!(rendered.reported, 1, "one call reports");
}

#[test]
fn a_gain_that_has_not_eased_back_is_never_reported_idle() {
    let (node, controls) = compressor::<f64>(Key::Own);
    controls.release.store(Seconds::new(10.0));
    let rendered = render_honouring_idle(
        Instance::new(node),
        OWN,
        RenderConfig::default(),
        &script(8, 1_200, Source::Silence, Source::Silence),
    );
    assert_eq!((rendered.skipped, rendered.reported), (0, 0));
}

#[test]
fn a_compressor_never_reports_idle_while_its_key_has_sound() {
    let (node, _) = compressor::<f64>(Key::SideChain);
    let rendered = render_honouring_idle(
        Instance::new(node),
        SIDE_CHAIN,
        RenderConfig::default(),
        &script(1, 1_500, Source::Noise(0.1), Source::Silence),
    );
    assert_eq!((rendered.skipped, rendered.reported), (0, 0));
}

#[test]
fn a_compressor_never_reports_idle_while_a_control_input_has_sound() {
    let (node, _) = compressor::<f64>(Key::Own);
    let rendered = render_honouring_idle(
        Instance::new(node),
        OWN,
        RenderConfig::default(),
        &script(1, 1_500, Source::Silence, Source::Noise(0.1)),
    );
    assert_eq!((rendered.skipped, rendered.reported), (0, 0));
}

#[test]
fn a_compressor_never_reports_idle_while_its_signal_has_sound() {
    let (node, _) = compressor::<f64>(Key::Own);
    let all_loud = vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); 1_500];
    let rendered =
        render_honouring_idle(Instance::new(node), OWN, RenderConfig::default(), &all_loud);
    assert_eq!((rendered.skipped, rendered.reported), (0, 0));
}

#[test]
fn a_makeup_written_while_the_compressor_is_skipped_is_heard_in_full_from_the_first_call_after_it()
{
    // A release of 5 ms rings out in about 52 blocks of 64, so the compressor is skipped from block
    // 55 on. The makeup is written at block 60, and the sound returns at block 83, well after the
    // ramp of 5 ms the calls the renderer skipped would have finished.
    let make = || {
        let (node, controls) = compressor::<f32>(Key::Own);
        controls.release.store(Seconds::new(0.005));
        Instance::new(node).with_tweak(move |block| {
            if block == 60 {
                controls.makeup.store(Db::new(6.0));
            }
        })
    };
    let step = |signal| InputBlock::new(BLOCK, signal, Source::Silence);
    let mut script = vec![step(Source::Noise(0.5)); 3];
    script.extend(vec![step(Source::Silence); 80]);
    script.extend(vec![step(Source::Noise(0.5)); 3]);
    let summary = idle_is_honest(make, OWN, RenderConfig::default(), &script).unwrap();
    assert!(summary.skipped > 20, "{} blocks skipped", summary.skipped);
}

#[test]
fn a_driven_compressor_is_skipped_once_its_gain_has_eased_back_and_its_reports_are_honest() {
    // The control inputs are driven in the loud blocks alone. The silences outlast the release of
    // 100 ms, so the node is skipped in them.
    let step = |signal, control| InputBlock::new(BLOCK, signal, control);
    let loud = vec![step(Source::Noise(0.5), Source::Noise(0.3)); 8];
    let quiet = vec![step(Source::Silence, Source::Silence); 1_200];
    let script = [&loud[..], &quiet, &loud, &quiet, &loud].concat();
    let summary = idle_is_honest(
        || Instance::new(compressor::<f64>(Key::Own).0),
        OWN,
        RenderConfig::default(),
        &script,
    )
    .unwrap();
    assert!(summary.skipped > 200, "{} blocks skipped", summary.skipped);
}

#[test]
fn a_makeup_written_as_the_tail_runs_out_ramps_to_its_aim_before_the_compressor_is_skipped() {
    let quick = || {
        let (node, controls) = compressor::<f64>(Key::Own);
        controls.attack.store(Seconds::new(0.002));
        controls.release.store(Seconds::new(0.002));
        (node, controls)
    };
    // The block whose call first reports, with nothing written.
    let (loud, silent) = (8, 200);
    let rendered = render_honouring_idle(
        Instance::new(quick().0),
        OWN,
        RenderConfig::default(),
        &script(loud, silent, Source::Silence, Source::Silence),
    );
    let reports = loud + silent - rendered.skipped - 1;
    // The write lands in that block, and sound comes back three blocks later, inside the ramp of
    // the makeup: a clear that jumped the makeup to its aim is heard against the ramp.
    let mut heard = script(loud, reports - loud + 3, Source::Silence, Source::Silence);
    heard.extend(script(8, silent, Source::Silence, Source::Silence));
    let written = || {
        let (node, controls) = quick();
        Instance::new(node).with_tweak_at((reports * BLOCK) as u64, move || {
            controls.makeup.store(Db::new(12.0));
        })
    };
    // Against a compressor with no input marked silent, which never reports.
    let config = RenderConfig::default();
    let called = rendered_every_block(written(), OWN, config, &heard);
    let skipped = render_honouring_idle(written(), OWN, config, &heard);
    assert!(skipped.reported > 0, "the compressor never reports");
    let bits = |blocks: &[Vec<f64>]| -> Vec<u64> {
        blocks.iter().flatten().map(|x| x.to_bits()).collect()
    };
    assert_eq!(bits(&skipped.blocks), bits(&called));
}

#[test]
fn a_release_shortened_while_the_gain_is_down_is_the_one_waited_for() {
    // A release of 2 s, set to 10 ms at the last loud frame: a time constant of 480 frames at
    // 48 kHz, which leaves 120 dB behind in ln(1e6) = 13.8 of them: 104 blocks of 64. The release
    // of 2 s would be 20 700 blocks.
    let (node, controls) = compressor::<f64>(Key::Own);
    controls.release.store(Seconds::new(2.0));
    let release = controls.release.clone();
    let instance = Instance::new(node).with_tweak_at((8 * BLOCK) as u64, move || {
        release.store(Seconds::new(0.01));
    });
    let mut script = vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); 8];
    script.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, Source::Silence);
        500
    ]);
    let rendered = render_honouring_idle(instance, OWN, RenderConfig::default(), &script);
    let called = script.len() - 8 - rendered.skipped;
    assert!(
        (104..=208).contains(&called),
        "{called} silent blocks before the node was skipped"
    );
}

#[test]
fn a_compressor_that_has_heard_only_silence_is_at_rest_and_skipped_after_one_call() {
    let (node, _) = compressor::<f64>(Key::Own);
    let script = vec![InputBlock::new(BLOCK, Source::Silence, Source::Silence); 20];
    let rendered =
        render_honouring_idle(Instance::new(node), OWN, RenderConfig::default(), &script);
    assert_eq!((rendered.reported, rendered.skipped), (1, 19));
}
