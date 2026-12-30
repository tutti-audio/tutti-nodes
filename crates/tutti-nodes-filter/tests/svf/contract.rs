//! The checks every node passes, over every response, both widths and a stereo filter.

use crate::support::{RESPONSES, SHAPE};
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_contract::{
    InputBlock, Instance, LatencyBy, Source, f32_agrees_with_f64, first_call_equals_silence_before,
    idle_is_honest, latency_is_as_declared, non_finite_input_does_not_latch,
    output_does_not_depend_on_the_cut, process_does_not_allocate, silent_control_equals_knob,
    writes_every_output_sample,
};
use tutti_graph_node::RenderConfig;
use tutti_nodes_filter::{Response, Svf};
use tutti_units::{Hz, Q};

/// A filter whose cutoff moves to a new value before every block, so a check also covers a cell
/// that changes, in blocks where the control inputs are silent and where they are not.
fn moving<F: Float>(map: ChannelMap, response: Response) -> Instance<F> {
    moving_every(map, response, 1)
}

/// [`moving`] with the cells moved once every `blocks` blocks.
fn moving_every<F: Float>(map: ChannelMap, response: Response, blocks: usize) -> Instance<F> {
    let (node, controls) = Svf::<F>::new(map, response, Hz::new(1_000.0), Q::BUTTERWORTH);
    Instance::new(node).with_tweak(move |block| {
        let block = block / blocks;
        controls
            .cutoff
            .store(Hz::new(500.0 * (1 + block % 7) as f64));
        controls
            .resonance
            .store(Q::new(0.5 + (block % 3) as f64).unwrap());
    })
}

fn every_check<F: Float>(map: ChannelMap) {
    let config = RenderConfig::default();
    for response in RESPONSES {
        let make = || moving::<F>(map, response);
        writes_every_output_sample(make, SHAPE, config).unwrap();
        non_finite_input_does_not_latch(make, SHAPE, config).unwrap();
        latency_is_as_declared(make, SHAPE, config, LatencyBy::Onset).unwrap();
        silent_control_equals_knob(make, SHAPE, config).unwrap();
        output_does_not_depend_on_the_cut(make, SHAPE, config).unwrap();
        process_does_not_allocate(make, SHAPE, config).unwrap();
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

/// The bound on the difference of the f32 and f64 output of a filter fed noise of amplitude 0.5
/// while its cells move, for a Q of at most 2.5 and a cutoff of at most 3.5 kHz: a few units in
/// the last place of an f32 at an output of a few units.
const WIDTH_BOUND: f64 = 1e-5;

#[test]
fn the_two_widths_play_the_same_stream_for_every_response() {
    let config = RenderConfig::default();
    for response in RESPONSES {
        f32_agrees_with_f64(
            || moving::<f32>(ChannelMap::STEREO, response),
            || moving::<f64>(ChannelMap::STEREO, response),
            SHAPE,
            config,
            None,
            WIDTH_BOUND,
        )
        .unwrap();
    }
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
        writes_every_output_sample(make, SHAPE, config).unwrap();
        non_finite_input_does_not_latch(make, SHAPE, config).unwrap();
        silent_control_equals_knob(make, SHAPE, config).unwrap();
        output_does_not_depend_on_the_cut(make, SHAPE, config).unwrap();
    }
}

/// Sound, a long silence on every input (the cells move during it), sound again, a burst on the
/// control inputs over a silent signal, silence, sound on the signal and on the control inputs.
fn idle_script(block: usize) -> Vec<InputBlock> {
    let step = |signal, control| InputBlock::new(block, signal, control);
    let mut script = vec![step(Source::Noise(0.5), Source::Silence); 3];
    script.extend(vec![step(Source::Silence, Source::Silence); 200]);
    script.extend(vec![step(Source::Noise(0.5), Source::Silence); 3]);
    script.extend(vec![step(Source::Silence, Source::Silence); 200]);
    script.extend(vec![step(Source::Silence, Source::Noise(0.5)); 4]);
    script.extend(vec![step(Source::Silence, Source::Silence); 200]);
    script.extend(vec![step(Source::Noise(0.5), Source::Noise(0.5)); 3]);
    script
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them_for_every_response() {
    let config = RenderConfig::default();
    for response in RESPONSES {
        let summary = idle_is_honest(
            // A move that shortens the tail starts the count again, so the cells move 100 blocks
            // apart, longer than the ring-out.
            || moving_every::<f32>(ChannelMap::STEREO, response, 100),
            SHAPE,
            config,
            &idle_script(64),
        )
        .unwrap();
        assert!(
            summary.skipped > 100,
            "{response:?}: the filter was skipped in {} blocks",
            summary.skipped
        );
        let summary = idle_is_honest(
            || moving_every::<f64>(ChannelMap::MONO, response, 100),
            SHAPE,
            config,
            &idle_script(100),
        )
        .unwrap();
        assert!(
            summary.skipped > 100,
            "{response:?}: the filter was skipped in {} blocks",
            summary.skipped
        );
    }
}

#[test]
fn a_filter_first_called_mid_stream_counts_its_frames_from_the_graphs_frame_0() {
    for first in [3, 1_003] {
        for response in RESPONSES {
            first_call_equals_silence_before(
                || {
                    Instance::new(
                        Svf::<f64>::new(
                            ChannelMap::MONO,
                            response,
                            Hz::new(1_000.0),
                            Q::BUTTERWORTH,
                        )
                        .0,
                    )
                },
                SHAPE,
                RenderConfig::default(),
                tutti_units::Frame::new(first),
            )
            .unwrap();
        }
    }
}
