//! The checks of `tutti-nodes-contract`, with events in and out.

use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_graph_contract::{
    Gap, InputBlock, Instance, Source, change_while_skipped_is_heard, event_while_skipped_is_heard,
    events_stay_within_the_declared_rate, f32_agrees_with_f64, first_call_equals_silence_before,
    idle_is_honest, output_does_not_depend_on_the_cut, process_does_not_allocate,
};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::midi::{EVENTS_ONLY, note_number, timed};
use tutti_nodes_midi::{
    Arpeggiator, ChannelMap, IntervalControl, MidiDelay, MidiFilter, NoteRepeat, Pass, Routes,
    ToMidi1, ToMidi2, Translation, Transpose, VelocityCurve, VelocityLaw,
};
use tutti_ump::Ump;
use tutti_ump::midi2::{ChannelVoice, ControlValue};
use tutti_units::{BeatDuration, Gain, Hz, Normalized, Seconds, Semitones};

use crate::support::{cc, channel, off, on, on2, two};
use crate::time::session;

#[derive(Clone, Copy, Debug)]
enum Which {
    Transpose,
    ChannelMap,
    MidiFilter,
    VelocityCurve,
    ToMidi1,
    ToMidi2,
    Arpeggiator,
    NoteRepeat,
    MidiDelay,
    SyncedArpeggiator,
    SyncedNoteRepeat,
    SyncedMidiDelay,
}

/// The nodes whose output is on an absolute grid, not relative to their input.
fn on_the_grid(which: Which) -> bool {
    matches!(which, Which::SyncedArpeggiator | Which::SyncedNoteRepeat)
}

const ALL: [Which; 12] = [
    Which::Transpose,
    Which::ChannelMap,
    Which::MidiFilter,
    Which::VelocityCurve,
    Which::ToMidi1,
    Which::ToMidi2,
    Which::Arpeggiator,
    Which::NoteRepeat,
    Which::MidiDelay,
    Which::SyncedArpeggiator,
    Which::SyncedNoteRepeat,
    Which::SyncedMidiDelay,
];

/// A node, and what writes its setting, if it has one that changes what it gives.
struct Made<F: Float> {
    instance: Instance<F>,
    write: Option<Box<dyn FnOnce()>>,
}

impl<F: Float> Made<F> {
    fn written(instance: Instance<F>, write: impl FnOnce() + 'static) -> Self {
        Self {
            instance,
            write: Some(Box::new(write)),
        }
    }

    fn fixed(instance: Instance<F>) -> Self {
        Self {
            instance,
            write: None,
        }
    }
}

/// The node of `which` with `events`, and a write to its setting that changes what it gives.
fn node<F: Float>(which: Which, events: Vec<Timed<Ump>>) -> Made<F> {
    fn with<F: Float>(
        node: impl tutti_graph_node::Node<F> + 'static,
        events: Vec<Timed<Ump>>,
    ) -> Instance<F> {
        Instance::new(node).with_events(0, events)
    }
    match which {
        Which::Transpose => {
            let (node, controls) = Transpose::new(Semitones::new(3.0));
            let write = move || controls.semitones.store(Semitones::new(-3.0));
            Made::written(with(node, events), write)
        }
        Which::ChannelMap => {
            let (node, controls) = ChannelMap::new(Routes::identity());
            let write = move || {
                controls
                    .routes
                    .set(Routes::identity().with(channel(0), channel(5)));
            };
            Made::written(with(node, events), write)
        }
        Which::MidiFilter => {
            let (node, controls) = MidiFilter::new(Pass::default());
            let write = move || {
                controls.pass.set(Pass {
                    low: note_number(100),
                    ..Pass::default()
                });
            };
            Made::written(with(node, events), write)
        }
        Which::VelocityCurve => {
            let (node, controls) = VelocityCurve::new(VelocityLaw::default());
            let write = move || {
                controls.law.set(VelocityLaw::Scale(Gain::new(0.5)));
            };
            Made::written(with(node, events), write)
        }
        Which::ToMidi1 => Made::fixed(with(ToMidi1::new(Translation::Default).0, events)),
        Which::ToMidi2 => Made::fixed(with(ToMidi2::new(Seconds::new(0.004)).0, events)),
        Which::Arpeggiator => {
            let (node, controls) = Arpeggiator::free(Hz::new(200.0), 7);
            let write = move || controls.gate.store(Normalized::clamped(0.25));
            Made::written(with(node, events), write)
        }
        Which::NoteRepeat => {
            let (node, controls) = NoteRepeat::free(Hz::new(200.0));
            let write = move || controls.gate.store(Normalized::clamped(0.25));
            Made::written(with(node, events), write)
        }
        Which::MidiDelay => {
            let (node, controls) = MidiDelay::free(Seconds::new(0.002));
            let write = move || controls.repeats.store(1);
            Made::written(with(node, events), write)
        }
        // A two-hundredth of a beat is 120 frames, and the loop of half a beat 12 000.
        Which::SyncedArpeggiator => {
            let (node, controls) = Arpeggiator::synced(session(), BeatDuration::new(0.005), 7);
            let write = move || controls.gate.store(Normalized::clamped(0.25));
            Made::written(with(node, events), write)
        }
        Which::SyncedNoteRepeat => {
            let (node, controls) = NoteRepeat::synced(session(), BeatDuration::new(0.005));
            let write = move || controls.gate.store(Normalized::clamped(0.25));
            Made::written(with(node, events), write)
        }
        Which::SyncedMidiDelay => {
            let (node, controls) = MidiDelay::synced(session(), BeatDuration::new(0.004));
            assert!(matches!(controls.interval, IntervalControl::Division(_)));
            let write = move || controls.repeats.store(1);
            Made::written(with(node, events), write)
        }
    }
}

/// What `which` is given every 700 frames, past the frames any check reads.
fn message(which: Which, k: u64) -> Vec<Timed<Ump>> {
    let at = k * 700;
    match which {
        // Data Entry with and without an LSB, so the timeout sends some.
        Which::ToMidi2 => vec![
            timed(at + 1, cc(101, 0)),
            timed(at + 1, cc(100, 0)),
            timed(at + 5, cc(6, 12)),
            timed(at + 100, on(60, 100)),
            timed(at + 300, cc(6, 7)),
            timed(at + 301, cc(38, 3)),
            timed(at + 400, off(60)),
        ],
        Which::ToMidi1 => vec![
            timed(
                at + 1,
                two(
                    0,
                    ChannelVoice::ControlChange {
                        controller: tutti_ump::midi1::control_change::ControllerNumber::new(7)
                            .unwrap(),
                        value: ControlValue::new(u32::MAX),
                    },
                ),
            ),
            timed(at + 5, on2(60, 40_000)),
            timed(
                at + 100,
                two(
                    0,
                    ChannelVoice::RegisteredController {
                        controller: tutti_ump::midi1::parameter_number::Rpn::PITCH_BEND_SENSITIVITY,
                        value: ControlValue::new(12 << 25),
                    },
                ),
            ),
            timed(at + 400, off(60)),
        ],
        _ => vec![
            timed(at + 5, on(60, 100)),
            timed(at + 50, on2(64, 30_000)),
            timed(at + 120, cc(1, 40)),
            timed(at + 250, off(60)),
            timed(at + 390, cc(123, 0)),
        ],
    }
}

fn phrase(which: Which) -> Vec<Timed<Ump>> {
    (0..30).flat_map(|k| message(which, k)).collect()
}

fn played<F: Float>(which: Which) -> Instance<F> {
    node(which, phrase(which)).instance
}

fn every_width<F: Float>() {
    let config = RenderConfig::default();
    for which in ALL {
        let make = || played::<F>(which);
        output_does_not_depend_on_the_cut(make, EVENTS_ONLY, config).unwrap();
        if !on_the_grid(which) {
            first_call_equals_silence_before(
                make,
                EVENTS_ONLY,
                config,
                tutti_units::Frame::new(1_003),
            )
            .unwrap();
        }
        process_does_not_allocate(make, EVENTS_ONLY, config).unwrap();
        events_stay_within_the_declared_rate(make, EVENTS_ONLY, config).unwrap();
    }
}

#[test]
fn every_event_node_cuts_starts_allocates_and_keeps_its_rate_at_f32() {
    every_width::<f32>();
}

#[test]
fn every_event_node_cuts_starts_allocates_and_keeps_its_rate_at_f64() {
    every_width::<f64>();
}

#[test]
fn the_widths_of_every_event_node_agree() {
    for which in ALL {
        f32_agrees_with_f64(
            || played::<f32>(which),
            || played::<f64>(which),
            EVENTS_ONLY,
            RenderConfig::default(),
            None,
            0.0,
        )
        .unwrap();
    }
}

#[test]
fn every_event_node_sleeps_between_its_events_and_gives_the_same() {
    let script = vec![InputBlock::new(64, Source::Silence, Source::Silence); 60];
    for which in ALL {
        let events: Vec<Timed<Ump>> = [message(which, 0), message(which, 3)].concat();
        let make = || node::<f64>(which, events.clone()).instance;
        let summary = idle_is_honest(make, EVENTS_ONLY, RenderConfig::default(), &script).unwrap();
        assert!(summary.skipped >= 20, "{which:?}: {summary:?}");
    }
}

#[test]
fn an_event_wakes_every_sleeping_event_node_at_its_frame() {
    let script = Gap::new(200);
    for which in ALL {
        let before = message(which, 0);
        // What the node gives an output for on its own.
        let event = match which {
            Which::ToMidi1 => on2(61, 9_000),
            _ => on(61, 90),
        };
        event_while_skipped_is_heard(
            || node::<f64>(which, before.clone()).instance,
            0,
            event,
            EVENTS_ONLY,
            RenderConfig::default(),
            script,
            0.0,
        )
        .unwrap();
    }
}

#[test]
fn a_setting_written_while_a_node_sleeps_is_heard() {
    let script = Gap::new(200);
    for which in ALL {
        let events: Vec<Timed<Ump>> = vec![
            timed(3, on(60, 100)),
            timed(100, off(60)),
            timed(script.resume_frame(), on(62, 100)),
        ];
        if node::<f64>(which, Vec::new()).write.is_none() {
            continue;
        }
        change_while_skipped_is_heard(
            || {
                let Made { instance, write } = node::<f64>(which, events.clone());
                (instance, write.expect("a setting"))
            },
            EVENTS_ONLY,
            RenderConfig::default(),
            script,
            0.0,
        )
        .unwrap();
    }
}
