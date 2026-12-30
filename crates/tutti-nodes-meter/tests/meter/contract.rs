//! The checks every node passes. A meter is a sink, so what the checks of an output do for another
//! node is done here for its readings: the same at every cut and with or without the idle reports,
//! the same at both widths, finite after a non-finite block, and no allocation in `process`.

use tutti_buffers::{ChannelMap, Float};
use tutti_graph_contract::{
    Combine, Instance, Shape, SinkReading, f32_agrees_with_f64, idle_is_honest,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, process_does_not_allocate,
    sound_between_silences,
};
use tutti_graph_node::RenderConfig;
use tutti_nodes_meter::{
    Level, LevelMeter, LoudnessMeter, Reading, ReadingValue, StereoMeter, TruePeakMeter,
};
use tutti_units::Samples;

const SIGNAL: Shape = Shape::new(1, 0);
const SIGNAL_AND_TIME: Shape = Shape::new(1, 1);

/// The frames of the check of the cut (and of sound after a non-finite block), and the frames
/// between those every cut ends a block on.
#[derive(Clone, Copy)]
struct Span {
    frames: usize,
    meet: usize,
}

/// A tenth of a second in stretches of 16 ms.
const SHORT: Span = Span {
    frames: 4_800,
    meet: 768,
};

/// 1.2 s in tenths of a second, so the momentary loudness has a value and the integrated loudness is
/// written at a whole second.
const PAST_A_SECOND: Span = Span {
    frames: 57_600,
    meet: 4_800,
};

/// The instance of a meter read through `read`, over the frames of `span`.
fn sink<F: Float>(
    instance: Instance<F>,
    span: Span,
    mut read: impl FnMut(&mut Vec<SinkReading>) + 'static,
) -> Instance<F> {
    instance.with_readings(
        Samples::new(span.frames),
        Samples::new(span.meet),
        move |_, out| read(out),
    )
}

fn reading<Q: ReadingValue>(slot: usize, reading: Reading<Q>, combine: Combine) -> SinkReading {
    SinkReading::new(
        slot,
        reading.frame().get(),
        reading.value().map(tutti_units::Quantity::get),
        combine,
    )
}

fn level<F: Float>(map: ChannelMap, level: Level, span: Span) -> Instance<F> {
    let (node, controls) = LevelMeter::<F>::new(map, level);
    let readings = controls.readings;
    let combine = match level {
        Level::Peak => Combine::Largest,
        Level::Rms => Combine::Latest,
    };
    sink(Instance::new(node), span, move |out| {
        for c in 0..readings.channels() {
            out.push(reading(c, readings.channel(c).unwrap(), combine));
        }
    })
}

fn loudness<F: Float>(map: ChannelMap, span: Span) -> Instance<F> {
    let (node, controls) = LoudnessMeter::<F>::new(map).unwrap();
    let readings = controls.readings;
    sink(Instance::new(node), span, move |out| {
        let four = [
            &readings.momentary,
            &readings.short_term,
            &readings.integrated,
            &readings.range,
        ];
        for (slot, readout) in four.into_iter().enumerate() {
            out.push(reading(slot, readout.get(), Combine::Latest));
        }
        for c in 0..readings.channels() {
            out.push(reading(
                4 + c,
                readings.true_peak(c).unwrap(),
                Combine::Latest,
            ));
        }
    })
}

fn true_peak<F: Float>(map: ChannelMap, span: Span) -> Instance<F> {
    let (node, controls) = TruePeakMeter::<F>::new(map);
    let readings = controls.readings;
    sink(Instance::new(node), span, move |out| {
        out.push(reading(0, readings.peak.get(), Combine::Latest));
        for c in 0..readings.channels() {
            out.push(reading(
                1 + c,
                readings.channel(c).unwrap(),
                Combine::Latest,
            ));
        }
    })
}

fn stereo<F: Float>(span: Span) -> Instance<F> {
    let (node, controls) = StereoMeter::<F>::new();
    let readings = controls.readings;
    sink(Instance::new(node), span, move |out| {
        out.push(reading(0, readings.correlation.get(), Combine::Latest));
        out.push(reading(1, readings.balance.get(), Combine::Latest));
        out.push(reading(2, readings.mid.get(), Combine::Latest));
        out.push(reading(3, readings.side.get(), Combine::Latest));
    })
}

/// Every check of a sink. `narrow` and `wide` are the meter at the two widths, `bound` how far
/// apart their readings may be.
fn every_check(
    narrow: impl Fn() -> Instance<f32>,
    wide: impl Fn() -> Instance<f64>,
    shape: Shape,
    bound: f64,
) {
    let config = RenderConfig::default();
    output_does_not_depend_on_the_cut(&wide, shape, config).unwrap();
    output_does_not_depend_on_the_cut(&narrow, shape, config).unwrap();
    non_finite_input_does_not_latch(&narrow, shape, config).unwrap();
    non_finite_input_does_not_latch(&wide, shape, config).unwrap();
    f32_agrees_with_f64(&narrow, &wide, shape, config, None, bound).unwrap();
    let summary = idle_is_honest(&wide, shape, config, &sound_between_silences(64, 320)).unwrap();
    assert_eq!(summary.skipped, 0, "a meter never reports idle");
}

fn process_allocates_nothing<F: Float>(make: impl Fn() -> Instance<F>, shape: Shape) {
    process_does_not_allocate(make, shape, RenderConfig::default()).unwrap();
}

#[test]
fn the_level_meters_pass_the_checks() {
    for kind in [Level::Peak, Level::Rms] {
        for map in [ChannelMap::MONO, ChannelMap::STEREO] {
            every_check(
                || level(map, kind, SHORT),
                || level(map, kind, SHORT),
                SIGNAL_AND_TIME,
                1e-3,
            );
            process_allocates_nothing(
                || Instance::new(LevelMeter::<f32>::new(map, kind).0),
                SIGNAL_AND_TIME,
            );
        }
    }
}

#[test]
fn the_loudness_meter_passes_the_checks() {
    for map in [ChannelMap::MONO, ChannelMap::STEREO] {
        every_check(
            || loudness(map, PAST_A_SECOND),
            || loudness(map, PAST_A_SECOND),
            SIGNAL,
            1e-3,
        );
        process_allocates_nothing(
            || Instance::new(LoudnessMeter::<f32>::new(map).unwrap().0),
            SIGNAL,
        );
    }
}

#[test]
fn the_true_peak_meter_passes_the_checks() {
    for map in [ChannelMap::MONO, ChannelMap::STEREO] {
        every_check(
            || true_peak(map, SHORT),
            || true_peak(map, SHORT),
            SIGNAL,
            1e-3,
        );
        process_allocates_nothing(|| Instance::new(TruePeakMeter::<f32>::new(map).0), SIGNAL);
    }
}

#[test]
fn the_stereo_meter_passes_the_checks() {
    every_check(|| stereo(SHORT), || stereo(SHORT), SIGNAL_AND_TIME, 1e-3);
    process_allocates_nothing(
        || Instance::new(StereoMeter::<f32>::new().0),
        SIGNAL_AND_TIME,
    );
}
