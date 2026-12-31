//! The checks of `tutti-nodes-contract`, with events.

use crate::support::{BLOCK, sent};
use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_graph_contract::{
    Gap, InputBlock, Instance, Source, event_while_skipped_is_heard, f32_agrees_with_f64,
    first_call_equals_silence_before, idle_is_honest, output_does_not_depend_on_the_cut,
    process_does_not_allocate, writes_every_output_sample,
};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::midi::{
    EVENTS_ONLY, control_change, note_number, note_off, note_on, pitch_bend, timed,
};
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_cv::{ControllersToCv, NoteToCv, PolyToCv, Signal};
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_ump::midi1::system::{self, RealTime};
use tutti_ump::midi2::{ChannelVoice, ControlValue};
use tutti_ump::{Group, Message, Ump, sysex7};

/// A phrase every 700 frames, past the frames any check reads: glides, a legato move, a bend, a
/// release and the system messages (Active Sensing, Master Coarse Tuning, a Single Note Tuning
/// Change, GM2 System On and System Reset).
fn phrase() -> Vec<Timed<Ump>> {
    let mut events = vec![
        sent(0, control_change(65, u32::MAX)),
        sent(0, control_change(5, 8 << 25)),
    ];
    events.extend((0..30).flat_map(|k| {
        let at = k * 700;
        [
            sent(at + 5, note_on(60, 30_000)),
            sent(at + 101, pitch_bend(0xC000_0000)),
            sent(at + 203, note_on(67, 50_000)),
            sent(at + 205, pitch_bend(0x8000_0000)),
            sent(at + 333, note_off(67)),
            sent(at + 455, note_off(60)),
        ]
    }));
    events.extend((0..30).flat_map(|k| system_messages(k * 700)));
    events.sort_by_key(|event| event.offset);
    events
}

fn system_messages(at: u64) -> Vec<Timed<Ump>> {
    let real_time = |frame, message| {
        let message = system::Message::RealTime(message);
        timed(frame, Message::System(Group::MIN, message).into())
    };
    let sysex = |frame, bytes: &[u8]| {
        let message = sysex7::Message::try_from(bytes).expect("a System Exclusive message");
        let packets = message.packets(Group::MIN);
        packets
            .map(|packet| timed(frame, packet))
            .collect::<Vec<_>>()
    };
    let mut events = vec![real_time(at + 2, RealTime::ActiveSensing)];
    let coarse = [0xF0, 0x7F, 0x7F, 0x04, 0x04, 0x00, 0x42, 0xF7];
    events.extend(sysex(at + 150, &coarse));
    let retune = [
        0xF0, 0x7F, 0x7F, 0x08, 0x02, 0x00, 0x01, 60, 61, 0x40, 0x00, 0xF7,
    ];
    events.extend(sysex(at + 250, &retune));
    events.extend(sysex(at + 500, &[0xF0, 0x7E, 0x7F, 0x09, 0x03, 0xF7]));
    events.push(real_time(at + 600, RealTime::Reset));
    events
}

fn played<F: Float>(node: NoteToCv) -> Instance<F> {
    Instance::new(node).with_events(0, phrase())
}

fn nodes() -> [NoteToCv; 2] {
    [
        NoteToCv::mono(note_number(69)),
        NoteToCv::legato(note_number(69)),
    ]
}

fn every_width<F: Float>() {
    let config = RenderConfig::default();
    for node in nodes() {
        let make = || played::<F>(node);
        writes_every_output_sample(make, EVENTS_ONLY, config).unwrap();
        output_does_not_depend_on_the_cut(make, EVENTS_ONLY, config).unwrap();
        first_call_equals_silence_before(make, EVENTS_ONLY, config, tutti_units::Frame::new(1_003))
            .unwrap();
        process_does_not_allocate(make, EVENTS_ONLY, config).unwrap();
    }
}

#[test]
fn a_note_to_cv_writes_cuts_starts_and_allocates_as_the_contract_says_at_f32() {
    every_width::<f32>();
}

#[test]
fn a_note_to_cv_writes_cuts_starts_and_allocates_as_the_contract_says_at_f64() {
    every_width::<f64>();
}

#[test]
fn the_widths_of_a_note_to_cv_agree() {
    for node in nodes() {
        f32_agrees_with_f64(
            || played::<f32>(node),
            || played::<f64>(node),
            EVENTS_ONLY,
            RenderConfig::default(),
            None,
            1e-6,
        )
        .unwrap();
    }
}

/// Messages that move no output: controllers and a bend with no note.
fn before_any_note() -> [Timed<Ump>; 4] {
    [
        sent(3, control_change(65, u32::MAX)),
        sent(3, control_change(5, 8 << 25)),
        sent(3, pitch_bend(u32::MAX)),
        sent(3, control_change(84, 48 << 25)),
    ]
}

#[test]
fn a_note_to_cv_sleeps_until_its_first_note_and_never_after() {
    let script = vec![InputBlock::new(BLOCK, Source::Silence, Source::Silence); 30];
    for node in nodes() {
        let make = || {
            Instance::<f64>::new(node)
                .with_events(0, before_any_note())
                .with_events(0, [sent(700, note_on(60, 30_000)), sent(750, note_off(60))])
        };
        let summary = idle_is_honest(make, EVENTS_ONLY, RenderConfig::default(), &script).unwrap();
        // Blocks 1 to 9: the note is in block 10, and its glide is running to the last.
        assert_eq!(summary.skipped, 9, "{summary:?}");
        let rendered = render_honouring_idle(make(), EVENTS_ONLY, RenderConfig::default(), &script);
        // The one call before the note marks all four outputs silent.
        assert!(rendered.silenced >= 4, "{rendered:?}");
    }
}

#[test]
fn a_note_wakes_a_sleeping_note_to_cv_at_its_frame() {
    let script = Gap::new(200);
    for node in nodes() {
        event_while_skipped_is_heard(
            || Instance::<f64>::new(node).with_events(0, before_any_note()),
            0,
            tutti_nodes_contract::midi::midi2_ump(
                tutti_nodes_contract::midi::first_address(),
                note_on(60, 30_000),
            ),
            EVENTS_ONLY,
            RenderConfig::default(),
            script,
            0.0,
        )
        .unwrap();
    }
}

/// A note that stays down: the gate is 1 and the pitch and velocity stand, and the node is skipped
/// with its outputs at them.
#[test]
fn a_note_to_cv_with_a_note_down_sleeps_with_its_gate_up() {
    let script = vec![InputBlock::new(BLOCK, Source::Silence, Source::Silence); 30];
    for node in nodes() {
        let make = || Instance::<f64>::new(node).with_events(0, [sent(700, note_on(72, 30_000))]);
        let summary = idle_is_honest(make, EVENTS_ONLY, RenderConfig::default(), &script).unwrap();
        // Blocks 1 to 9 before the note, and those after block 10, which holds it.
        assert_eq!(summary.skipped, 9 + 19, "{summary:?}");
    }
}

/// With Active Sensing's time running, the node is called so that it reaches the frame at which
/// the voices are turned off (330 ms past the last message).
#[test]
fn a_note_to_cv_with_a_note_down_is_called_while_active_sensing_waits() {
    let script = vec![InputBlock::new(BLOCK, Source::Silence, Source::Silence); 300];
    let sensing = || {
        let message = system::Message::RealTime(RealTime::ActiveSensing);
        timed(0, Message::System(Group::MIN, message).into())
    };
    for node in nodes() {
        let make = || {
            Instance::<f64>::new(node)
                .with_events(0, [sensing()])
                .with_events(0, [sent(5, note_on(72, 30_000))])
        };
        let summary = idle_is_honest(make, EVENTS_ONLY, RenderConfig::default(), &script).unwrap();
        // The time runs out on frame 15 840, in block 30: the node is called until then.
        let waiting = 15_840 / BLOCK + 1;
        assert!(
            summary.skipped > 0 && summary.skipped <= 300 - waiting,
            "{summary:?}"
        );
    }
}

/// Signals that are all zero until a message moves them.
fn controllers() -> ControllersToCv {
    let brightness = ControllerNumber::new(74).unwrap();
    ControllersToCv::new([
        Signal::Controller(brightness),
        Signal::PitchBend,
        Signal::ChannelPressure,
        Signal::NotePressure,
    ])
    .expect("signals a message moves")
}

fn pressure(value: u32) -> ChannelVoice {
    ChannelVoice::PolyPressure {
        note: note_number(60),
        value: ControlValue::new(value),
    }
}

/// Every signal moved every 300 frames.
fn moves() -> Vec<Timed<Ump>> {
    (0..60)
        .flat_map(|k| {
            let at = u64::from(k) * 300;
            [
                sent(at + 3, control_change(74, k << 26)),
                sent(at + 5, note_on(60, 30_000)),
                sent(at + 71, pitch_bend(k << 26)),
                sent(
                    at + 130,
                    ChannelVoice::ChannelPressure(ControlValue::new(k << 26)),
                ),
                sent(at + 201, pressure(k << 26)),
                sent(at + 250, note_off(60)),
            ]
        })
        .collect()
}

fn moved<F: Float>() -> Instance<F> {
    Instance::new(controllers()).with_events(0, moves())
}

fn controllers_at<F: Float>() {
    let config = RenderConfig::default();
    writes_every_output_sample(moved::<F>, EVENTS_ONLY, config).unwrap();
    output_does_not_depend_on_the_cut(moved::<F>, EVENTS_ONLY, config).unwrap();
    first_call_equals_silence_before(
        moved::<F>,
        EVENTS_ONLY,
        config,
        tutti_units::Frame::new(1_003),
    )
    .unwrap();
    process_does_not_allocate(moved::<F>, EVENTS_ONLY, config).unwrap();
}

#[test]
fn a_controllers_to_cv_writes_cuts_starts_and_allocates_as_the_contract_says() {
    controllers_at::<f32>();
    controllers_at::<f64>();
    f32_agrees_with_f64(
        moved::<f32>,
        moved::<f64>,
        EVENTS_ONLY,
        RenderConfig::default(),
        None,
        1e-6,
    )
    .unwrap();
}

#[test]
fn a_controllers_to_cv_sleeps_while_every_signal_is_zero() {
    let script = vec![InputBlock::new(BLOCK, Source::Silence, Source::Silence); 30];
    let make = || {
        Instance::<f64>::new(controllers()).with_events(
            0,
            [
                sent(700, control_change(74, 1 << 31)),
                sent(900, control_change(74, 0)),
            ],
        )
    };
    let summary = idle_is_honest(make, EVENTS_ONLY, RenderConfig::default(), &script).unwrap();
    // Every block but the first and those the two messages are in: the brightness between them is
    // named.
    assert_eq!(summary.skipped, 30 - 3, "{summary:?}");
    let volume = ControllerNumber::CHANNEL_VOLUME;
    let kept = || {
        let node = ControllersToCv::new([Signal::Controller(volume)]).expect("a value");
        Instance::<f64>::new(node).with_events(0, [sent(700, control_change(74, 1))])
    };
    // General MIDI's volume is not zero: the node sleeps with it named. Block 0 reports, and block
    // 1, which holds the message, is called.
    let summary = idle_is_honest(kept, EVENTS_ONLY, RenderConfig::default(), &script).unwrap();
    assert_eq!(summary.skipped, 28, "{summary:?}");
}

#[test]
fn a_message_wakes_a_sleeping_controllers_to_cv_at_its_frame() {
    let script = Gap::new(200);
    for event in [
        control_change(74, u32::MAX),
        pitch_bend(u32::MAX),
        note_on(60, 30_000),
    ] {
        event_while_skipped_is_heard(
            || Instance::<f64>::new(controllers()).with_events(0, [sent(3, pressure(u32::MAX))]),
            0,
            tutti_nodes_contract::midi::midi2_ump(
                tutti_nodes_contract::midi::first_address(),
                event,
            ),
            EVENTS_ONLY,
            RenderConfig::default(),
            script,
            0.0,
        )
        .unwrap();
    }
}

/// Two voices for the phrase's notes, and one, which every second note steals.
fn polys() -> [PolyToCv; 2] {
    [2, 1].map(|voices| {
        let voices = core::num::NonZeroUsize::new(voices).expect("a voice");
        PolyToCv::new(voices, note_number(69)).expect("at most 16")
    })
}

/// Each of the phrase's two notes pushed harder once it is down, for the outputs that give a
/// note's own pressure.
fn pushed() -> Vec<Timed<Ump>> {
    (0..30)
        .flat_map(|k| {
            [60, 67].map(|key| {
                let pressure = ChannelVoice::PolyPressure {
                    note: note_number(key),
                    value: ControlValue::MAX,
                };
                sent(k * 700 + 210, pressure)
            })
        })
        .collect()
}

fn every_width_of_a_poly<F: Float>() {
    let config = RenderConfig::default();
    for node in polys() {
        let make = || {
            Instance::<F>::new(node)
                .with_events(0, phrase())
                .with_events(0, pushed())
        };
        writes_every_output_sample(make, EVENTS_ONLY, config).unwrap();
        output_does_not_depend_on_the_cut(make, EVENTS_ONLY, config).unwrap();
        first_call_equals_silence_before(make, EVENTS_ONLY, config, tutti_units::Frame::new(1_003))
            .unwrap();
        process_does_not_allocate(make, EVENTS_ONLY, config).unwrap();
    }
}

#[test]
fn a_poly_to_cv_writes_cuts_starts_and_allocates_as_the_contract_says() {
    every_width_of_a_poly::<f32>();
    every_width_of_a_poly::<f64>();
    for node in polys() {
        f32_agrees_with_f64(
            || Instance::<f32>::new(node).with_events(0, phrase()),
            || Instance::<f64>::new(node).with_events(0, phrase()),
            EVENTS_ONLY,
            RenderConfig::default(),
            None,
            1e-6,
        )
        .unwrap();
    }
}

#[test]
fn a_poly_to_cv_sleeps_until_its_first_note_and_never_after() {
    let script = vec![InputBlock::new(BLOCK, Source::Silence, Source::Silence); 30];
    for node in polys() {
        let make = || {
            Instance::<f64>::new(node)
                .with_events(0, before_any_note())
                .with_events(0, [sent(700, note_on(60, 30_000)), sent(750, note_off(60))])
        };
        let summary = idle_is_honest(make, EVENTS_ONLY, RenderConfig::default(), &script).unwrap();
        assert_eq!(summary.skipped, 9, "{summary:?}");
    }
}
