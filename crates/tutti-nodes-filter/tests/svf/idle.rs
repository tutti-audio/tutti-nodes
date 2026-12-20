//! Idle: the filter reports it once its ring-out is over, and not before.

use crate::support::{SHAPE, filter};
use tutti_buffers::ChannelCount;
use tutti_buffers::{Block, Planes, PlanesMut};
use tutti_dsp_section::{Filter, Svf as Design, SvfCoefficients};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::{Instance, Source, Step, render_honouring_idle};
use tutti_nodes_filter::Response;
use tutti_units::{Hz, Q, SampleRate, Samples};

const BLOCK: usize = 64;

fn script(loud: usize, silent: usize, control: Source) -> Vec<Step> {
    let mut script = vec![Step::new(BLOCK, Source::Impulse(0), Source::Silence); loud];
    script.extend(vec![Step::new(BLOCK, Source::Silence, control); silent]);
    script
}

#[test]
fn the_output_is_the_dsp_filters_until_the_ring_out_is_over_and_exact_zero_after_it() {
    let butterworth = std::f64::consts::FRAC_1_SQRT_2;
    let blocks = 60;
    let (node, _) = filter::<f64>(Response::LowPass, 200.0, butterworth);
    let rendered = render_honouring_idle(
        Instance::new(node),
        SHAPE,
        RenderConfig::default(),
        &script(1, blocks, Source::Silence),
    );
    let (heard, skipped) = (rendered.blocks, rendered.skipped);
    assert!(skipped > 0 && skipped < blocks, "{skipped} blocks skipped");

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
        let mut input = vec![0.0; BLOCK];
        if index == 0 {
            input[0] = 1.0;
        }
        let mut want = vec![0.0; BLOCK];
        let mut block = Block::new(
            Planes::new(&input, ChannelCount::MONO).unwrap(),
            PlanesMut::new(&mut want, ChannelCount::MONO).unwrap(),
        )
        .unwrap();
        bare.process(&mut block).unwrap();
        if index < blocks + 1 - skipped {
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
    // What the node left out is below 120 dB under the impulse: the report cut no audible ring.
    assert!(left_out < 1e-5, "the node left out a ring of {left_out}");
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
    let all_loud = vec![Step::new(BLOCK, Source::Noise(0.5), Source::Silence); 100];
    let rendered = render_honouring_idle(
        Instance::new(node),
        SHAPE,
        RenderConfig::default(),
        &all_loud,
    );
    assert_eq!((rendered.skipped, rendered.reported), (0, 0));
}
