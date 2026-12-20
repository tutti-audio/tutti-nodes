//! The checks every node passes, over every response, both widths and a stereo filter.

use crate::support::{RESPONSES, SHAPE};
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Lerp;
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::{
    Instance, Source, Step, idle_is_honest, impulse_arrives_at_latency,
    non_finite_input_does_not_latch, process_does_not_allocate, silent_control_equals_cell,
    writes_every_output_sample,
};
use tutti_nodes_filter::{Response, Svf};
use tutti_units::{Hz, Q};

/// A filter whose cutoff moves to a new value before every block, so a check also covers a cell
/// that changes, in blocks where the control inputs are silent and where they are not.
fn moving<F: Float + Lerp>(map: ChannelMap, response: Response) -> Instance<F> {
    let (node, controls) = Svf::<F>::new(map, response, Hz::new(1_000.0), Q::BUTTERWORTH);
    Instance::new(node).with_tweak(move |block| {
        controls
            .cutoff
            .store(Hz::new(500.0 * (1 + block % 7) as f64));
        controls
            .resonance
            .store(Q::new(0.5 + (block % 3) as f64).unwrap());
    })
}

fn every_check<F: Float + Lerp>(map: ChannelMap) {
    let config = RenderConfig::default();
    for response in RESPONSES {
        let make = || moving::<F>(map, response);
        writes_every_output_sample(make, SHAPE, config);
        non_finite_input_does_not_latch(make, SHAPE, config);
        impulse_arrives_at_latency(make, SHAPE, config);
        silent_control_equals_cell(make, SHAPE, config);
        process_does_not_allocate(make, SHAPE, config);
    }
}

#[test]
fn every_response_passes_the_checks_at_f32_mono() {
    every_check::<f32>(ChannelMap::MONO);
}

#[test]
fn every_response_passes_the_checks_at_f64_mono() {
    every_check::<f64>(ChannelMap::MONO);
}

#[test]
fn every_response_passes_the_checks_at_f32_stereo() {
    every_check::<f32>(ChannelMap::STEREO);
}

#[test]
fn every_response_passes_the_checks_at_f64_stereo() {
    every_check::<f64>(ChannelMap::STEREO);
}

#[test]
fn the_checks_hold_in_blocks_of_one_frame_and_at_the_largest_block() {
    use tutti_buffers::MaxBlock;
    use tutti_graph_node::RenderMode;
    use tutti_units::{SampleRate, Samples};
    for max in [1, 16, 17, 4096] {
        let config = RenderConfig::new(
            SampleRate::HZ_44100,
            MaxBlock::new(Samples::new(max)).unwrap(),
            RenderMode::Realtime,
        );
        let make = || moving::<f32>(ChannelMap::MONO, Response::LowPass);
        writes_every_output_sample(make, SHAPE, config);
        non_finite_input_does_not_latch(make, SHAPE, config);
        silent_control_equals_cell(make, SHAPE, config);
    }
}

/// Sound, a long silence on every input (the cells move during it), sound again, a burst on the
/// control inputs over a silent signal, silence, sound on the signal and on the control inputs.
fn idle_script(block: usize) -> Vec<Step> {
    let step = |signal, control| Step::new(block, signal, control);
    let mut script = vec![step(Source::Noise(0.5), Source::Silence); 3];
    script.extend(vec![step(Source::Silence, Source::Silence); 60]);
    script.extend(vec![step(Source::Noise(0.5), Source::Silence); 3]);
    script.extend(vec![step(Source::Silence, Source::Silence); 60]);
    script.extend(vec![step(Source::Silence, Source::Noise(0.5)); 4]);
    script.extend(vec![step(Source::Silence, Source::Silence); 60]);
    script.extend(vec![step(Source::Noise(0.5), Source::Noise(0.5)); 3]);
    script
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them_for_every_response() {
    let config = RenderConfig::default();
    for response in RESPONSES {
        let summary = idle_is_honest(
            || moving::<f32>(ChannelMap::STEREO, response),
            SHAPE,
            config,
            &idle_script(64),
        );
        assert!(
            summary.skipped > 100,
            "{response:?}: the filter was skipped in {} blocks",
            summary.skipped
        );
        let summary = idle_is_honest(
            || moving::<f64>(ChannelMap::MONO, response),
            SHAPE,
            config,
            &idle_script(100),
        );
        assert!(
            summary.skipped > 100,
            "{response:?}: the filter was skipped in {} blocks",
            summary.skipped
        );
    }
}
