//! An instrument's effect settings on the control inputs of the reverb, the chorus and the
//! chorus's send, with each effect's cells at `EffectSettings::initial` (General MIDI 2 sections
//! 4.4 and 4.5).

use core::num::NonZeroUsize;

use tutti_buffers::ChannelMap;
use tutti_dsp_delay_line::DelayTime;
use tutti_dsp_reverb::MaxDecay;
use tutti_dsp_time_varying_delay::Sweep;
use tutti_events::Timed;
use tutti_graph_contract::{Calls, InputBlock, Instance, Shape, Source, render};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::midi::timed;
use tutti_nodes_delay::{SweptDelay, SweptDelayControls};
use tutti_nodes_gain::Vca;
use tutti_nodes_instrument::{EffectSettings, Instrument, MelodicPatch, SynthVoice};
use tutti_nodes_reverb::Fdn;
use tutti_ump::{Group, Ump, sysex7};
use tutti_units::{Hz, Phase, Seconds};
use tutti_voice_allocation::VoiceConfig;

const BLOCK: usize = 64;

/// The frames of 10 ms at the 48 kHz of the default configuration.
const TEN_MS: usize = 480;

/// The control outputs of the instrument, after its six stereo planes.
const REVERB_TIME: usize = 0;
const CHORUS_RATE: usize = 1;
const CHORUS_DEPTH: usize = 2;
const CHORUS_FEEDBACK: usize = 3;
const CHORUS_TO_REVERB: usize = 4;

/// What the instrument's output `output` gives once it has had a Global Parameter Control of
/// GM2's effect `slot` (CA-024): `parameter` at `value`.
fn setting(output: usize, slot: u8, parameter: u8, value: u8) -> f64 {
    let bytes = [
        0xF0, 0x7F, 0x7F, 0x04, 0x05, 0x01, 0x01, 0x01, 0x01, slot, parameter, value, 0xF7,
    ];
    let message = sysex7::Message::try_from(&bytes[..]).expect("a System Exclusive message");
    let events: Vec<Timed<Ump>> = message
        .packets(Group::MIN)
        .map(|packet| timed(0, packet))
        .collect();
    let rules = VoiceConfig::poly(NonZeroUsize::MIN);
    let node = Instrument::new(rules, MelodicPatch, SynthVoice::new().0).0;
    let shape = Shape::new(0, 1);
    let script = [InputBlock::new(BLOCK, Source::Silence, Source::Silence)];
    let blocks = render(
        Instance::<f64>::new(node).with_events(0, events),
        shape,
        RenderConfig::default(),
        &script,
        Calls::EveryBlock,
    )
    .unwrap()
    .blocks;
    blocks[0][(6 + output) * BLOCK + BLOCK - 1]
}

/// The planes of a node's output over `blocks` blocks of `step`, the first with its impulse.
fn planes(
    instance: Instance<f64>,
    shape: Shape,
    step: InputBlock,
    blocks: usize,
    count: usize,
) -> Vec<Vec<f64>> {
    let rendered = render(
        instance,
        shape,
        RenderConfig::default(),
        &vec![step; blocks],
        Calls::EveryBlock,
    )
    .unwrap()
    .blocks;
    let mut planes = vec![Vec::new(); count];
    for block in rendered {
        for (plane, part) in planes.iter_mut().zip(block.chunks(step.frames)) {
            plane.extend_from_slice(part);
        }
    }
    planes
}

/// The Reverb Time of value 93 (section 4.4.2) on the `low` input of an `Fdn` whose `low` is the
/// initial one is the `Fdn` whose `low` is that time.
#[test]
fn a_reverb_time_reaches_the_low_decay_of_an_fdn() {
    let seconds = ((93.0 - 40.0) * 0.025_f64).exp();
    let offset = setting(REVERB_TIME, 1, 1, 93);
    let fdn = |low: Seconds, input: f64| {
        let (node, controls) = Fdn::<f64>::new(ChannelMap::STEREO, 8, MaxDecay::DEFAULT);
        controls.low.store(low);
        let shape = Shape::new(1, 10);
        let step = InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence)
            .with_control(0, Source::Constant(input));
        planes(Instance::new(node), shape, step, 100, 2)
    };
    let initial = EffectSettings::initial().reverb_time;
    let wired = fdn(initial, offset);
    let told = fdn(Seconds::new(seconds), 0.0);
    let apart = |a: &[Vec<f64>], b: &[Vec<f64>]| {
        let pairs = a.iter().flatten().zip(b.iter().flatten());
        pairs.fold(0.0_f64, |most, (a, b)| most.max((a - b).abs()))
    };
    assert!(apart(&wired, &told) < 1e-9, "{}", apart(&wired, &told));
    assert!(apart(&wired, &fdn(initial, 0.0)) > 1e-3, "the time moves");
}

/// A chorus at the initial settings around `centre`, but for what `change` writes.
fn chorus(centre: Seconds, change: impl FnOnce(&SweptDelayControls)) -> Instance<f64> {
    let initial = EffectSettings::initial();
    let sweep = Sweep {
        centre,
        depth: initial.chorus_depth,
        rate: initial.chorus_rate,
        feedback: initial.chorus_feedback,
    };
    let (node, controls) = SweptDelay::new(
        ChannelMap::STEREO,
        DelayTime::new(Seconds::new(0.05)).expect("a delay time"),
        sweep,
        Phase::new(0.25).expect("a phase"),
    );
    change(&controls);
    Instance::new(node)
}

/// The signal and the centre, depth, rate and feedback inputs of a swept delay.
const SWEPT: Shape = Shape::new(1, 4);

/// Section 4.5.4: at Feedback value 112 each echo is `112 * 0.763` % of the one before.
#[test]
fn a_feedback_reaches_the_chorus() {
    let offset = setting(CHORUS_FEEDBACK, 2, 3, 112);
    let node = chorus(Seconds::new(0.01), |controls| {
        controls.depth.store(Seconds::ZERO);
    });
    let step = InputBlock::new(BLOCK, Source::Impulse(0), Source::Silence)
        .with_control(3, Source::Constant(offset));
    let [left, _] = <[Vec<f64>; 2]>::try_from(planes(node, SWEPT, step, 16, 2)).expect("stereo");
    let ratio = left[2 * TEN_MS] / left[TEN_MS];
    assert!((ratio - 112.0 * 0.763 / 100.0).abs() < 1e-9, "{ratio}");
}

/// Section 4.5.3: at Mod Depth value 63 the delay swings 20 ms peak to peak, so 10 ms either
/// side. With the sweep stopped, the right channel stands a quarter cycle on, at its top.
#[test]
fn a_mod_depth_reaches_the_chorus() {
    let offset = setting(CHORUS_DEPTH, 2, 2, 63);
    let node = chorus(Seconds::new(0.02), |controls| {
        controls.rate.store(Hz::ZERO);
        controls.feedback.store(tutti_units::Feedback::NEUTRAL);
    });
    let step = InputBlock::new(BLOCK, Source::Impulse(0), Source::Silence)
        .with_control(1, Source::Constant(offset));
    let [_, right] = <[Vec<f64>; 2]>::try_from(planes(node, SWEPT, step, 32, 2)).expect("stereo");
    let (at, peak) = right
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
        .expect("frames");
    assert_eq!(at, 3 * TEN_MS, "20 ms of centre and 10 ms of depth");
    assert!((peak - 1.0).abs() < 1e-9, "{peak}");
}

/// Section 4.5.2: the Mod Rate of value 82 on the rate input of a chorus at the initial rate is
/// the chorus whose rate is `82 * 0.122` Hz.
#[test]
fn a_mod_rate_reaches_the_chorus() {
    let offset = setting(CHORUS_RATE, 2, 1, 82);
    let noise = InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence);
    let wired = planes(
        chorus(Seconds::new(0.01), |_| {}),
        SWEPT,
        noise.with_control(2, Source::Constant(offset)),
        100,
        2,
    );
    let told = |rate: f64| {
        let node = chorus(Seconds::new(0.01), |controls| {
            controls.rate.store(Hz::new(rate));
        });
        planes(node, SWEPT, noise, 100, 2)
    };
    let apart = |b: &[Vec<f64>]| {
        let pairs = wired.iter().flatten().zip(b.iter().flatten());
        pairs.fold(0.0_f64, |most, (a, b)| most.max((a - b).abs()))
    };
    let same = apart(&told(82.0 * 0.122));
    assert!(same < 1e-9, "{same}");
    assert!(apart(&told(3.0 * 0.122)) > 1e-3, "the rate moves");
}

/// Section 4.5.5: the chorus's output goes to the reverb at `value * 0.787` %, through a `Vca`,
/// and not at all in the initial status.
#[test]
fn the_send_to_reverb_reaches_the_vca_on_the_chorus() {
    let shape = Shape::new(1, 1);
    for (value, level) in [(None, 0.0), (Some(100), 100.0 * 0.787 / 100.0)] {
        let offset = value.map_or(0.0, |value| setting(CHORUS_TO_REVERB, 2, 4, value));
        let vca = Instance::new(Vca::<f64>::new(ChannelMap::MONO));
        let step = InputBlock::new(BLOCK, Source::Constant(0.5), Source::Constant(offset));
        let out = planes(vca, shape, step, 1, 1);
        assert!(
            out[0].iter().all(|&y| (y - 0.5 * level).abs() < 1e-12),
            "{value:?}: {}",
            out[0][0]
        );
    }
}
