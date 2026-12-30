//! The taps pass the checks of a sink: their streams are the same frames at the same stamps at every
//! cut, whether idle reports are honoured and at both widths, and a non-finite input is passed
//! through and nothing of it is kept.

use tutti_buffers::{ChannelCount, ChannelMap, Float, PlanesBuf};
use tutti_events::Timed;
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::{
    Combine, Instance, Shape, Sink, SinkReading, Source, Step, f32_readings_agree_with_f64,
    idle_reports_keep_the_readings, midi, non_finite_input_leaves_readings_finite,
    process_does_not_allocate, readings_do_not_depend_on_the_cut, sound_between_silences,
    standard_script,
};
use tutti_nodes_tap::{AudioTap, EventTap, Pull, TapItem};
use tutti_units::Samples;

const AUDIO: Shape = Shape {
    signals: 1,
    controls: 0,
};
const EVENTS: Shape = Shape {
    signals: 0,
    controls: 0,
};

/// The frames of the longest stretch a test plays, which the ring holds whole.
const RING: usize = 1 << 16;

/// The stream of an audio tap: a reading for every sample, and one for the frames lost, which stays
/// at zero.
fn audio<F: Float>(map: ChannelMap) -> Sink<F> {
    let (node, mut reader) = AudioTap::<F>::new(map, Samples::new(RING));
    let channels = reader.channels();
    let mut buffer = PlanesBuf::<F>::zero(channels, Samples::new(512));
    Sink::new(Instance::new(node), move |out| {
        out.push(SinkReading {
            slot: channels.count(),
            frame: 0,
            value: Some(reader.losses().get() as f64),
            combine: Combine::Latest,
        });
        while let Pull::Ready(span) = reader.pull(buffer.as_planes_mut()) {
            let planes = buffer.as_planes();
            for channel in 0..channels.count() {
                let samples = &planes.plane(channel)[..span.frames.get()];
                for (at, &x) in samples.iter().enumerate() {
                    out.push(SinkReading {
                        slot: channel,
                        frame: span.start.get() + at as u64,
                        value: Some(x.into()),
                        combine: Combine::Each,
                    });
                }
            }
        }
    })
}

#[test]
fn the_audio_tap_passes_the_checks() {
    let config = RenderConfig::default();
    for map in [
        ChannelMap::MONO,
        ChannelMap::Discrete(ChannelCount::clamped(3)),
    ] {
        readings_do_not_depend_on_the_cut(|| audio::<f64>(map), AUDIO, config, 2_400, 768);
        readings_do_not_depend_on_the_cut(|| audio::<f32>(map), AUDIO, config, 2_400, 768);
        non_finite_input_leaves_readings_finite(|| audio::<f32>(map), AUDIO, config, 512);
        let summary = idle_reports_keep_the_readings(
            || audio::<f64>(map),
            AUDIO,
            config,
            &sound_between_silences(64, 40),
        );
        assert_eq!(summary.skipped, 0, "a tap never reports idle");
        f32_readings_agree_with_f64(
            || audio::<f32>(map),
            || audio::<f64>(map),
            AUDIO,
            config,
            &standard_script(config.max_block().get(), Source::Silence),
            f64::from(f32::EPSILON),
        );
        process_does_not_allocate(
            || Instance::new(AudioTap::<f32>::new(map, Samples::new(RING)).0),
            AUDIO,
            config,
        );
    }
}

/// Notes on, at frames that fall at the start, the middle and the end of blocks of several lengths.
fn notes() -> Vec<Timed<tutti_ump::Ump>> {
    [0, 1, 16, 63, 64, 500, 511, 512, 513, 1_200, 2_047]
        .into_iter()
        .enumerate()
        .map(|(n, frame)| {
            midi::timed(
                frame,
                midi::midi2_ump(midi::first_address(), midi::note_on(60 + n as u8, 100)),
            )
        })
        .collect()
}

fn events<F: Float>() -> Sink<F> {
    let (node, mut reader) = EventTap::<F>::new(256);
    let instance = Instance::new(node).with_events(0, notes());
    Sink::new(instance, move |out| {
        out.push(SinkReading {
            slot: 1,
            frame: 0,
            value: Some(reader.losses().lost as f64),
            combine: Combine::Latest,
        });
        while let Pull::Ready(item) = reader.pull() {
            let TapItem::Event(event) = item else {
                continue;
            };
            out.push(SinkReading {
                slot: 0,
                frame: event.frame.get(),
                value: Some(f64::from(event.event.words()[1])),
                combine: Combine::Each,
            });
        }
    })
}

#[test]
fn the_event_tap_passes_the_checks() {
    let config = RenderConfig::default();
    readings_do_not_depend_on_the_cut(events::<f64>, EVENTS, config, 2_400, 768);
    // Blocks without a note between blocks with one, so a skip would be possible.
    let script = vec![Step::new(64, Source::Silence, Source::Silence); 40];
    let summary = idle_reports_keep_the_readings(events::<f64>, EVENTS, config, &script);
    assert_eq!(summary.skipped, 0, "a tap never reports idle");
    f32_readings_agree_with_f64(events::<f32>, events::<f64>, EVENTS, config, &script, 0.0);
    process_does_not_allocate(
        || Instance::new(EventTap::<f32>::new(256).0).with_events(0, notes()),
        EVENTS,
        config,
    );
}
