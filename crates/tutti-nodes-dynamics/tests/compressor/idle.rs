//! Idle: the compressor reports it once the gain has eased back, and not before.

use crate::support::{OWN, SIDE_CHAIN, compressor};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::{Instance, Source, Step, idle_is_honest, render_honouring_idle};
use tutti_nodes_dynamics::Key;
use tutti_units::{Db, Seconds};

const BLOCK: usize = 64;

/// Sound, a long silence on every input, sound again, a burst on the control inputs over a
/// silent signal, silence, sound on the signal, the key and the control inputs. The silences are
/// longer than the release the contract's compressor moves through (5 ms at most).
pub(crate) fn idle_script(block: usize, key: Key) -> Vec<Step> {
    let step = |signal, control| {
        let step = Step::new(block, signal, control);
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

fn script(loud: usize, silent: usize, key: Source, control: Source) -> Vec<Step> {
    let mut script = vec![
        Step::new(BLOCK, Source::Constant(0.5), Source::Silence)
            .with_signal(1, Source::Constant(0.5));
        loud
    ];
    script.extend(vec![
        Step::new(BLOCK, Source::Silence, control)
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
    let all_loud = vec![Step::new(BLOCK, Source::Noise(0.5), Source::Silence); 1_500];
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
    let step = |signal| Step::new(BLOCK, signal, Source::Silence);
    let mut script = vec![step(Source::Noise(0.5)); 3];
    script.extend(vec![step(Source::Silence); 80]);
    script.extend(vec![step(Source::Noise(0.5)); 3]);
    let summary = idle_is_honest(make, OWN, RenderConfig::default(), &script);
    assert!(summary.skipped > 20, "{} blocks skipped", summary.skipped);
}

#[test]
fn a_driven_compressor_is_skipped_once_its_gain_has_eased_back_and_its_reports_are_honest() {
    // The control inputs are driven in the loud blocks alone. The silences outlast the release of
    // 100 ms, so the node is skipped in them.
    let step = |signal, control| Step::new(BLOCK, signal, control);
    let loud = vec![step(Source::Noise(0.5), Source::Noise(0.3)); 8];
    let quiet = vec![step(Source::Silence, Source::Silence); 1_200];
    let script = [&loud[..], &quiet, &loud, &quiet, &loud].concat();
    let summary = idle_is_honest(
        || Instance::new(compressor::<f64>(Key::Own).0),
        OWN,
        RenderConfig::default(),
        &script,
    );
    assert!(summary.skipped > 200, "{} blocks skipped", summary.skipped);
}
