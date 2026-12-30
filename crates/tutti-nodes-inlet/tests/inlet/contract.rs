//! The checks every node passes, for the plain inlet, the following inlet and the event inlet at
//! both widths.
//!
//! An inlet has no input, so the checks that feed one do not apply. The ring is filled with a
//! sine before each script, enough for the longest script. The following inlet's ratio follows the
//! ring's fill once per block, so its output depends on where the blocks are cut: it is not
//! given `output_does_not_depend_on_the_cut`, and the plain inlet is. The event inlet's ring is
//! filled with events at frames of the graph, which its checks of events read.

use crate::support::{RATE, config, note_on};
use tutti_buffers::{ChannelMap, Float, Interleaved};
use tutti_graph_contract::{
    InputBlock, Instance, Shape, Source, events_stay_within_the_declared_rate, f32_agrees_with_f64,
    first_call_equals_silence_before, idle_is_honest, non_finite_input_does_not_latch,
    output_does_not_depend_on_the_cut, process_does_not_allocate, writes_every_output_sample,
};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_inlet::{EventInlet, FollowingInlet, Inlet};
use tutti_units::{Frame, Samples};

const SHAPE: Shape = Shape::new(0, 0);

/// The frames each ring is filled with: more than any script of the checks plays.
const PREFILL: usize = 12_000;
const CAPACITY: usize = 16_384;

/// The same stream at both widths: an f32 sine, carried to f64 exactly.
fn stream<F: Float>(map: ChannelMap) -> Vec<F> {
    (0..PREFILL)
        .flat_map(|n| {
            (0..map.channels().count())
                .map(move |c| F::from_f32((0.01 * (n * (c + 1)) as f32).sin() * 0.5))
        })
        .collect()
}

fn filled_inlet<F: Float>(map: ChannelMap) -> Instance<F> {
    let (node, mut writer) = Inlet::<F>::new(map, Samples::new(CAPACITY), RATE);
    writer
        .push(Interleaved::new(&stream::<F>(map), map.channels()).unwrap())
        .unwrap();
    Instance::new(node)
}

fn following<F: Float + rubato::Sample>(map: ChannelMap) -> Instance<F> {
    let (node, mut writer, _readings) =
        FollowingInlet::<F>::new(map, Samples::new(CAPACITY), RATE, Samples::new(256));
    writer
        .push(Interleaved::new(&stream::<F>(map), map.channels()).unwrap())
        .unwrap();
    Instance::new(node)
}

fn every_plain_check<F: Float>(map: ChannelMap) {
    let config: RenderConfig = config(512);
    writes_every_output_sample(|| filled_inlet::<F>(map), SHAPE, config).unwrap();
    non_finite_input_does_not_latch(|| filled_inlet::<F>(map), SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(|| filled_inlet::<F>(map), SHAPE, config).unwrap();
    process_does_not_allocate(|| filled_inlet::<F>(map), SHAPE, config).unwrap();
}

fn every_following_check<F: Float + rubato::Sample>(map: ChannelMap) {
    let config: RenderConfig = config(512);
    writes_every_output_sample(|| following::<F>(map), SHAPE, config).unwrap();
    non_finite_input_does_not_latch(|| following::<F>(map), SHAPE, config).unwrap();
    process_does_not_allocate(|| following::<F>(map), SHAPE, config).unwrap();
}

#[test]
fn the_plain_inlet_passes_the_checks_at_f32_mono() {
    every_plain_check::<f32>(ChannelMap::MONO);
}

#[test]
fn the_plain_inlet_passes_the_checks_at_f64_stereo() {
    every_plain_check::<f64>(ChannelMap::STEREO);
}

#[test]
fn the_following_inlet_passes_the_checks_at_f32_mono() {
    every_following_check::<f32>(ChannelMap::MONO);
}

#[test]
fn the_following_inlet_passes_the_checks_at_f64_stereo() {
    every_following_check::<f64>(ChannelMap::STEREO);
}

#[test]
fn the_plain_inlet_plays_the_same_stream_at_both_widths() {
    f32_agrees_with_f64(
        || filled_inlet::<f32>(ChannelMap::STEREO),
        || filled_inlet::<f64>(ChannelMap::STEREO),
        SHAPE,
        config(512),
        None,
        0.0,
    )
    .unwrap();
}

/// The two widths of the resampler differ by the rounding of an f32 in a 64-tap sum of values under
/// 0.5, a few units of 6e-8.
#[test]
fn the_following_inlet_plays_the_same_stream_at_both_widths() {
    f32_agrees_with_f64(
        || following::<f32>(ChannelMap::STEREO),
        || following::<f64>(ChannelMap::STEREO),
        SHAPE,
        config(512),
        None,
        1e-5,
    )
    .unwrap();
}

/// An event inlet of a ring of 64 events holding a note every 37 frames from `from`, 16 of them,
/// each with its own note number: they end before frame `from + 600`.
fn filled_events<F: Float>(from: u64) -> Instance<F> {
    let (node, mut writer) = EventInlet::new(64);
    for n in 0..16 {
        writer
            .push(Frame::new(from + 3 + 37 * u64::from(n)), note_on(n))
            .unwrap();
    }
    Instance::new(node)
}

fn every_event_check<F: Float>() {
    let config: RenderConfig = config(512);
    writes_every_output_sample(|| filled_events::<F>(0), SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(|| filled_events::<F>(0), SHAPE, config).unwrap();
    // The frames of the ring are the graph's, so both runs of the check play the events from 1003.
    first_call_equals_silence_before(
        || filled_events::<F>(1003),
        SHAPE,
        config,
        tutti_units::Frame::new(1003),
    )
    .unwrap();
    events_stay_within_the_declared_rate(|| filled_events::<F>(0), SHAPE, config).unwrap();
    process_does_not_allocate(|| filled_events::<F>(0), SHAPE, config).unwrap();
    let script = vec![InputBlock::new(64, Source::Silence, Source::Silence); 20];
    let idle = idle_is_honest(|| filled_events::<F>(0), SHAPE, config, &script).unwrap();
    assert_eq!(idle.skipped, 0);
}

#[test]
fn the_event_inlet_passes_the_checks_at_f32() {
    every_event_check::<f32>();
}

#[test]
fn the_event_inlet_passes_the_checks_at_f64() {
    every_event_check::<f64>();
}

#[test]
fn the_event_inlet_gives_the_same_events_at_both_widths() {
    f32_agrees_with_f64(
        || filled_events::<f32>(0),
        || filled_events::<f64>(0),
        SHAPE,
        config(512),
        None,
        0.0,
    )
    .unwrap();
}

/// Nothing in a ring wakes a skipped inlet, so none reports idle: a script of sound and long
/// silences on the (absent) inputs skips no call.
#[test]
fn no_inlet_reports_idle() {
    let script = vec![InputBlock::new(64, Source::Silence, Source::Silence); 200];
    let rendered = render_honouring_idle(
        filled_inlet::<f32>(ChannelMap::MONO),
        SHAPE,
        config(64),
        &script,
    );
    assert_eq!((rendered.skipped, rendered.reported), (0, 0));
    let rendered = render_honouring_idle(
        following::<f32>(ChannelMap::MONO),
        SHAPE,
        config(64),
        &script,
    );
    assert_eq!((rendered.skipped, rendered.reported), (0, 0));
}
