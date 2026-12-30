//! Idle: the filter reports it once its ring-out is over, and not before.

use crate::support::{SHAPE, filter};
use tutti_buffers::ChannelCount;
use tutti_buffers::{Block, Planes, PlanesMut};
use tutti_dsp_section::{Filter, Svf as Design, SvfCoefficients};
use tutti_graph_contract::{InputBlock, Instance, Source};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_filter::Response;
use tutti_units::{Hz, Q, SampleRate, Samples};

const BLOCK: usize = 64;

fn script(loud: usize, silent: usize, control: Source) -> Vec<InputBlock> {
    let mut script = vec![InputBlock::new(BLOCK, Source::Impulse(0), Source::Silence); loud];
    script.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, control);
        silent
    ]);
    script
}

#[test]
fn the_output_is_the_dsp_filters_until_the_ring_out_is_over_and_exact_zero_after_it() {
    let butterworth = std::f64::consts::FRAC_1_SQRT_2;
    let (loud, silent) = (8, 60);
    let (node, _) = filter::<f64>(Response::LowPass, 200.0, butterworth);
    // A constant 1.0 for 8 blocks lets the filter come to rest near 1, so the ring-out that follows
    // is large enough for a report that comes too soon to show.
    let mut steps = vec![InputBlock::new(BLOCK, Source::Constant(1.0), Source::Silence); loud];
    steps.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, Source::Silence);
        silent
    ]);
    let rendered =
        render_honouring_idle(Instance::new(node), SHAPE, RenderConfig::default(), &steps);
    let (heard, skipped) = (rendered.blocks, rendered.skipped);
    assert!(skipped > 0 && skipped < silent, "{skipped} blocks skipped");

    // The dsp filter over the same signal is the oracle for what the node leaves out.
    let design = SvfCoefficients::from(
        Design::<f64>::lowpass(
            Hz::new(200.0),
            Q::new(butterworth).unwrap(),
            SampleRate::HZ_48000,
        )
        .unwrap(),
    );
    let mut bare = Filter::new(ChannelCount::MONO, design, Samples::new(16));
    let mut left_out: f64 = 0.0;
    for (index, node_block) in heard.iter().enumerate() {
        let input = vec![if index < loud { 1.0 } else { 0.0 }; BLOCK];
        let mut want = vec![0.0_f64; BLOCK];
        let mut block = Block::new(
            Planes::new(&input, ChannelCount::MONO).unwrap(),
            PlanesMut::new(&mut want, ChannelCount::MONO).unwrap(),
        )
        .unwrap();
        bare.process(&mut block).unwrap();
        if index < loud + silent - skipped {
            assert_eq!(
                node_block.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                want.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                "block {index} is the dsp filter's",
            );
        } else {
            assert!(
                node_block.iter().all(|&x| x.to_bits() == 0),
                "block {index} is +0.0"
            );
            left_out = left_out.max(want.iter().fold(0.0, |peak, x| peak.max(x.abs())));
        }
    }
    // What the node left out is below 120 dB under the filter's peak output of about 1.
    assert!(left_out < 1e-6, "the node left out a ring of {left_out}");
}

#[test]
fn a_filter_whose_states_are_zero_reports_idle_without_waiting_for_its_tail() {
    // A cutoff of 20 Hz at a Q of 1000 has a tail of tens of seconds, and a filter that has heard
    // nothing is at rest: the first silent call reports, and every one after it is skipped.
    let (node, _) = filter::<f64>(Response::LowPass, 20.0, 1_000.0);
    let rendered = render_honouring_idle(
        Instance::new(node),
        SHAPE,
        RenderConfig::default(),
        &script(0, 100, Source::Silence),
    );
    assert_eq!(rendered.skipped, 99);
}

#[test]
fn a_ring_out_longer_than_the_silence_is_never_reported_as_idle() {
    // A cutoff of 20 Hz at a Q of 1000 rings for tens of seconds.
    let (node, _) = filter::<f64>(Response::LowPass, 20.0, 1_000.0);
    let rendered = render_honouring_idle(
        Instance::new(node),
        SHAPE,
        RenderConfig::default(),
        &script(1, 400, Source::Silence),
    );
    assert_eq!((rendered.skipped, rendered.reported), (0, 0));
}

#[test]
fn a_filter_never_reports_idle_while_a_control_input_has_sound() {
    let (node, _) = filter::<f64>(Response::LowPass, 1_000.0, 0.7);
    let rendered = render_honouring_idle(
        Instance::new(node),
        SHAPE,
        RenderConfig::default(),
        &script(1, 100, Source::Noise(0.1)),
    );
    assert_eq!((rendered.skipped, rendered.reported), (0, 0));
}

#[test]
fn a_filter_never_reports_idle_while_its_input_has_sound() {
    let (node, _) = filter::<f64>(Response::LowPass, 1_000.0, 0.7);
    let all_loud = vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); 100];
    let rendered = render_honouring_idle(
        Instance::new(node),
        SHAPE,
        RenderConfig::default(),
        &all_loud,
    );
    assert_eq!((rendered.skipped, rendered.reported), (0, 0));
}

#[test]
fn a_block_with_sound_in_the_middle_of_the_silence_restarts_the_count() {
    // A cutoff of 200 Hz rings for about 1200 frames to 120 dB. Two stretches of 640 silent frames
    // with a loud block between them add up to more than that, but neither is long enough.
    let (node, _) = filter::<f64>(Response::LowPass, 200.0, std::f64::consts::FRAC_1_SQRT_2);
    let mut steps = script(1, 10, Source::Silence);
    steps.push(InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence));
    steps.extend(script(0, 10, Source::Silence));
    let rendered =
        render_honouring_idle(Instance::new(node), SHAPE, RenderConfig::default(), &steps);
    assert_eq!((rendered.skipped, rendered.reported), (0, 0));
}
