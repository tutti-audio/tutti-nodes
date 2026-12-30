//! What each node that keeps notes gives over a removed wire and when it is removed.

use arc_lend::Publisher;
use tutti_buffers::MaxBlock;
use tutti_graph::{Graph, NodeKey, Port, Wire};
use tutti_graph_contract::{Release, Released, removal_ends_what_it_started};
use tutti_graph_node::Node;
use tutti_nodes_contract::RELEASE_BLOCK;
use tutti_nodes_contract::midi::{naks_the_time_it_sent, stops_what_it_started};
use tutti_nodes_inlet::EventInlet;
use tutti_nodes_midi::tutti_midi_file::clip::Timeline;
use tutti_nodes_midi::tutti_timeline::{Playback, Transport};
use tutti_nodes_midi::tutti_universal_sysex::mtc::{Rate, TimeCode};
use tutti_nodes_midi::{
    Arpeggiator, ChannelMap, ClipTimeline, ClockOut, MidiClip, MidiDelay, MidiFilter, MtcOut,
    NoteRepeat, Pass, Routes, ToMidi1, ToMidi2, Translation, Transpose, VelocityCurve, VelocityLaw,
};
use tutti_nodes_tap::{EventTap, Pull, TapItem};
use tutti_tempo::TempoMap;
use tutti_units::{Beat, Bpm, Frame, Hz, Normalized, SampleRate, Samples, Seconds, Semitones};

use crate::midi_clip::placed;
use crate::support::{cc, channel, off, on, on2, one, seven};
use tutti_ump::midi1::channel_voice;
use tutti_ump::midi1::control_change::ControllerNumber;

/// Two keys pressed and never let go, and a third pressed and let go.
fn keys() -> Vec<(u64, tutti_ump::Ump)> {
    vec![
        (10, on(60, 100)),
        (20, on(64, 100)),
        (30, on(67, 100)),
        (40, off(67)),
    ]
}

/// What `make` releases, fed [`keys`].
fn released(make: impl Fn() -> Box<dyn Node<f32>>) -> Released {
    removal_ends_what_it_started(
        make,
        &Release::NotesOff {
            input: keys().to_vec(),
        },
        2,
    )
    .unwrap()
}

/// Two notes over the wire and two at the end, and nothing else.
fn assert_two_notes(got: &Released) {
    assert_eq!((got.over_the_wire, got.at_the_end), (2, 2));
    assert_eq!(got.others, [Vec::new(), Vec::new()]);
}

#[test]
fn a_transpose_releases_the_notes_it_shifted() {
    let got = released(|| Box::new(Transpose::new(Semitones::new(7.0)).0));
    assert_two_notes(&got);
}

#[test]
fn a_filter_releases_the_notes_it_kept() {
    let got = released(|| Box::new(MidiFilter::new(Pass::default()).0));
    assert_two_notes(&got);
}

#[test]
fn a_channel_map_releases_the_notes_where_it_sent_them() {
    let got = released(|| {
        let routes = Routes::identity().with(channel(0), channel(5));
        Box::new(ChannelMap::new(routes).0)
    });
    assert_two_notes(&got);
}

#[test]
fn an_arpeggiator_releases_its_step_and_what_it_passed_on() {
    let got = released(|| {
        let (node, controls) = Arpeggiator::free(Hz::new(200.0), 7);
        controls.gate.store(Normalized::new(1.0).unwrap());
        Box::new(node)
    });
    // One key of the chord sounds at a time.
    assert_eq!((got.over_the_wire, got.at_the_end), (1, 1));
    assert_eq!(got.others, [Vec::new(), Vec::new()]);
}

#[test]
fn a_note_repeat_releases_the_step_of_every_key() {
    let got = released(|| {
        let (node, controls) = NoteRepeat::free(Hz::new(200.0));
        controls.gate.store(Normalized::new(1.0).unwrap());
        Box::new(node)
    });
    assert_two_notes(&got);
}

#[test]
fn a_midi_delay_releases_the_notes_passed_through_and_their_echoes() {
    let got = released(|| Box::new(MidiDelay::free(Seconds::new(0.002)).0));
    // The keys that are down, and the echoes of them that have started and have no end yet.
    assert_eq!(got.over_the_wire, got.at_the_end);
    assert!(got.over_the_wire > 2, "{got:?}");
    assert_eq!(got.others, [Vec::new(), Vec::new()]);
}

#[test]
fn a_velocity_curve_releases_the_notes_it_passed_on() {
    let got = released(|| Box::new(VelocityCurve::new(VelocityLaw::default()).0));
    assert_two_notes(&got);
}

#[test]
fn a_translation_to_midi1_releases_in_midi1_what_came_in_midi2() {
    let input = [(10, on2(60, 40_000)), (20, on2(64, 40_000))];
    let got = removal_ends_what_it_started(
        || Box::new(ToMidi1::new(Translation::Default).0),
        &Release::NotesOff {
            input: input.to_vec(),
        },
        2,
    )
    .unwrap();
    // The contract holds each Note Off to the protocol of its Note On on the wire.
    assert_two_notes(&got);
}

#[test]
fn a_translation_to_midi2_releases_in_midi2_what_came_in_midi1() {
    let got = released(|| Box::new(ToMidi2::new(Seconds::new(0.004)).0));
    assert_two_notes(&got);
}

/// The wire into a node that passes notes on is removed: its source releases over it, and the
/// node passes the Note Offs on.
#[test]
fn a_removed_wire_into_a_velocity_curve_is_released_by_its_source() {
    let parts = Graph::<f32>::builder()
        .max_block(MaxBlock::new(Samples::new(RELEASE_BLOCK)).unwrap())
        .workers(0)
        .build()
        .unwrap();
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);
    let (inlet, mut writer) = EventInlet::new(8);
    let (curve, _) = VelocityCurve::new(VelocityLaw::default());
    let (tap, mut reader) = EventTap::<f32>::new(64);
    let keys = [NodeKey::new(1), NodeKey::new(2), NodeKey::new(3)];
    let inlet = graph.add(keys[0], Box::new(inlet)).unwrap();
    let curve = graph.add(keys[1], Box::new(curve)).unwrap();
    let tap = graph.add(keys[2], Box::new(tap)).unwrap();
    let [from] = inlet.event_outputs().indices().unwrap();
    let [into] = curve.event_inputs().indices().unwrap();
    let [out] = curve.event_outputs().indices().unwrap();
    let [to] = tap.event_inputs().indices().unwrap();
    let first = Wire::event(Port::new(keys[0], from), Port::new(keys[1], into));
    graph.connect(first).unwrap();
    graph
        .connect(Wire::event(Port::new(keys[1], out), Port::new(keys[2], to)))
        .unwrap();
    graph.commit().unwrap();
    writer.push(Frame::new(10), on(60, 100)).unwrap();
    let mut render = || {
        renderer.render(Samples::new(RELEASE_BLOCK), |_, _, _| {});
        let mut heard = Vec::new();
        while let Pull::Ready(item) = reader.pull() {
            if let TapItem::Event(event) = item {
                heard.push((event.frame.get(), event.event));
            }
        }
        heard
    };
    assert_eq!(render(), [(10, on(60, 100))]);
    assert!(graph.disconnect(first).unwrap());
    graph.commit().unwrap();
    assert_eq!(render(), [(RELEASE_BLOCK as u64, off(60))]);
    assert_eq!(render(), []);
}

fn playing() -> Publisher<Transport> {
    let transport = Transport::new(
        TempoMap::constant(Bpm::new(120.0).unwrap()),
        Default::default(),
        SampleRate::HZ_48000,
        Samples::new(RELEASE_BLOCK),
    )
    .with_playback(Playback::Playing {
        since: Frame::ZERO,
        from: Beat::ZERO,
    })
    .unwrap();
    Publisher::new(transport)
}

#[test]
fn a_midi_clip_releases_its_notes_and_lifts_the_pedals_its_clip_pressed() {
    let got = removal_ends_what_it_started(
        || {
            let mut timeline = Timeline::default();
            // Two notes longer than the test, the damper down and the volume moved.
            timeline.packets = [on(60, 100), on(64, 100), cc(64, 127), cc(7, 20)]
                .into_iter()
                .map(|packet| (Beat::ZERO, packet))
                .collect();
            let clip = ClipTimeline::try_from(&timeline).unwrap();
            Box::new(MidiClip::new(playing(), clip, placed()).expect("a clip").0)
        },
        &Release::NotesOff { input: Vec::new() },
        2,
    )
    .unwrap();
    assert_eq!((got.over_the_wire, got.at_the_end), (2, 2));
    // The pedal is lifted; the volume keeps no note sounding and stays.
    assert_eq!(got.others, [vec![cc(64, 0)], vec![cc(64, 0)]]);
}

#[test]
fn a_note_past_the_capacity_of_a_velocity_curve_is_not_sent_and_is_counted() {
    let (node, controls) = VelocityCurve::new(VelocityLaw::default());
    let mut chain = crate::support::Chain::new(vec![Box::new(node.with_capacity(1))], 8);
    chain.send(10, on(60, 100));
    chain.send(20, on(64, 100));
    assert_eq!(chain.render(1), [(10, on(60, 100))]);
    assert_eq!(controls.losses().refused, 1);
}

#[test]
fn a_removed_mtc_out_sends_its_receivers_a_nak() {
    let make = || -> Box<dyn Node<f32>> {
        let origin = TimeCode::from_frame_count(0, Rate::Fps25);
        Box::new(MtcOut::new(playing(), origin).0)
    };
    naks_the_time_it_sent(make, 2);
}

#[test]
fn a_removed_clock_out_stops_its_receivers() {
    stops_what_it_started(|| Box::new(ClockOut::new(playing()).0), 2);
}

/// The damper, Sostenuto and Hold 2 down on two channels, and a note.
fn pedals() -> Vec<(u64, tutti_ump::Ump)> {
    let mut input = vec![(5, on(60, 100))];
    for channel in [0, 1] {
        input.extend([64, 66, 69].map(|pedal| (10, pedal_on(channel, pedal, 127))));
    }
    input
}

fn pedal_on(channel: u8, controller: u8, value: u8) -> tutti_ump::Ump {
    one(
        channel,
        channel_voice::Message::ControlChange {
            controller: ControllerNumber::new(controller).unwrap(),
            value: seven(value),
        },
    )
}

/// The node `make` builds, with room for one note, is fed [`pedals`]: each removal gives the
/// Note Off and lifts the six pedals, which its final call has room for.
fn lifts_the_pedals_it_passed_on(make: impl Fn() -> Box<dyn Node<f32>>) {
    let got = removal_ends_what_it_started(
        make,
        &Release::NotesOff {
            input: pedals().to_vec(),
        },
        2,
    )
    .unwrap();
    let lifts: Vec<_> = [0, 1]
        .into_iter()
        .flat_map(|channel| [64, 66, 69].map(|pedal| pedal_on(channel, pedal, 0)))
        .collect();
    assert_eq!((got.over_the_wire, got.at_the_end), (1, 1));
    assert_eq!(got.others, [lifts.clone(), lifts]);
}

#[test]
fn a_note_keeping_node_lifts_the_pedals_it_passed_on() {
    lifts_the_pedals_it_passed_on(|| {
        Box::new(Transpose::new(Semitones::new(7.0)).0.with_capacity(1))
    });
}

#[test]
fn a_velocity_curve_lifts_the_pedals_it_passed_on() {
    lifts_the_pedals_it_passed_on(|| {
        Box::new(
            VelocityCurve::new(VelocityLaw::default())
                .0
                .with_capacity(1),
        )
    });
}

#[test]
fn a_channel_map_lifts_the_pedals_on_the_channels_it_sent_them() {
    let input = [(5, on(60, 100)), (10, pedal_on(0, 64, 127))];
    let got = removal_ends_what_it_started(
        || {
            let routes = Routes::identity().with(channel(0), channel(5));
            Box::new(ChannelMap::new(routes).0)
        },
        &Release::NotesOff {
            input: input.to_vec(),
        },
        2,
    )
    .unwrap();
    let lift = vec![pedal_on(5, 64, 0)];
    assert_eq!(got.others, [lift.clone(), lift]);
}
