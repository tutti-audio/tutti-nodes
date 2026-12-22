//! The checks every node passes. A meter has no output, so the checks of the output (every sample
//! written, no latched NaN, the same bits at every cut, the width agreement) hold with nothing to
//! compare; what they still prove is that the node accepts every block, a non-finite input and the
//! rig's silent marks without a panic, and that `process` allocates nothing.

use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::{
    Instance, Shape, idle_is_honest, non_finite_input_does_not_latch,
    output_does_not_depend_on_the_cut, process_does_not_allocate, silent_control_equals_cell,
    sound_between_silences, writes_every_output_sample,
};
use tutti_nodes_meter::{Level, LevelMeter, LoudnessMeter, StereoMeter, TruePeakMeter};
use tutti_units::Seconds;

const SIGNAL: Shape = Shape {
    signals: 1,
    controls: 0,
};
const SIGNAL_AND_TIME: Shape = Shape {
    signals: 1,
    controls: 1,
};

fn every_check<F: Float>(mut make: impl FnMut() -> Instance<F>, shape: Shape) {
    let config = RenderConfig::default();
    writes_every_output_sample(&mut make, shape, config);
    non_finite_input_does_not_latch(&mut make, shape, config);
    output_does_not_depend_on_the_cut(&mut make, shape, config);
    process_does_not_allocate(&mut make, shape, config);
    if shape.controls > 0 {
        silent_control_equals_cell(&mut make, shape, config);
    }
    let summary = idle_is_honest(&mut make, shape, config, &sound_between_silences(64, 100));
    assert_eq!(summary.skipped, 0, "a meter never reports idle");
}

fn level<F: Float>(map: ChannelMap, level: Level) -> Instance<F> {
    Instance::new(LevelMeter::<F>::new(map, level).0)
}

#[test]
fn the_level_meters_pass_the_checks() {
    for level_kind in [Level::Peak, Level::Rms] {
        every_check::<f32>(|| level(ChannelMap::MONO, level_kind), SIGNAL_AND_TIME);
        every_check::<f64>(|| level(ChannelMap::STEREO, level_kind), SIGNAL_AND_TIME);
    }
}

#[test]
fn the_loudness_meter_passes_the_checks() {
    let make = |map: ChannelMap| {
        move || {
            Instance::new(
                LoudnessMeter::<f32>::new(map, Seconds::new(60.0))
                    .unwrap()
                    .0,
            )
        }
    };
    every_check::<f32>(make(ChannelMap::MONO), SIGNAL);
    every_check::<f32>(make(ChannelMap::STEREO), SIGNAL);
}

#[test]
fn the_true_peak_meter_passes_the_checks() {
    every_check::<f32>(
        || Instance::new(TruePeakMeter::<f32>::new(ChannelMap::MONO).0),
        SIGNAL,
    );
    every_check::<f64>(
        || Instance::new(TruePeakMeter::<f64>::new(ChannelMap::STEREO).0),
        SIGNAL,
    );
}

#[test]
fn the_stereo_meter_passes_the_checks() {
    every_check::<f32>(
        || Instance::new(StereoMeter::<f32>::new().0),
        SIGNAL_AND_TIME,
    );
    every_check::<f64>(
        || Instance::new(StereoMeter::<f64>::new().0),
        SIGNAL_AND_TIME,
    );
}
