//! What each node that keeps notes gives over a removed wire and when it is removed.

use tutti_graph_node::Node;
use tutti_midi_nodes_event::tutti_midi_file::clip::Timeline;
use tutti_midi_nodes_event::tutti_timeline::{Playback, Transport};
use tutti_midi_nodes_event::{
    Arpeggiator, ChannelMap, ClipPlayer, ClipTimeline, MidiDelay, MidiFilter, NoteRepeat, Pass,
    Publisher, Routes, Transpose,
};
use tutti_nodes_contract::{RELEASE_BLOCK, Released, releases_what_it_sounds};
use tutti_tempo::TempoMap;
use tutti_units::{Beat, Bpm, Frame, Hz, Normalized, SampleRate, Samples, Seconds, Semitones};

use crate::support::{cc, channel, off, on};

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
    releases_what_it_sounds(make, &keys(), 2)
}

/// Two notes over the wire and two at the end, and nothing else.
fn two_notes() -> Released {
    Released {
        over_the_wire: 2,
        at_the_end: 2,
        others: [Vec::new(), Vec::new()],
    }
}

#[test]
fn a_transpose_releases_the_notes_it_shifted() {
    let got = released(|| Box::new(Transpose::new(Semitones::new(7.0)).0));
    assert_eq!(got, two_notes());
}

#[test]
fn a_filter_releases_the_notes_it_kept() {
    let got = released(|| Box::new(MidiFilter::new(Pass::default()).0));
    assert_eq!(got, two_notes());
}

#[test]
fn a_channel_map_releases_the_notes_where_it_sent_them() {
    let got = released(|| {
        let routes = Routes::identity().with(channel(0), channel(5));
        Box::new(ChannelMap::new(routes).0)
    });
    assert_eq!(got, two_notes());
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
    assert_eq!(got, two_notes());
}

#[test]
fn a_midi_delay_releases_the_notes_passed_through_and_their_echoes() {
    let got = released(|| Box::new(MidiDelay::free(Seconds::new(0.002)).0));
    // The keys that are down, and the echoes of them that have started and have no end yet.
    assert_eq!(got.over_the_wire, got.at_the_end);
    assert!(got.over_the_wire > 2, "{got:?}");
    assert_eq!(got.others, [Vec::new(), Vec::new()]);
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
        recording: false,
    })
    .unwrap();
    Publisher::new(transport)
}

#[test]
fn a_clip_player_releases_its_notes_and_lifts_the_pedals_its_clip_pressed() {
    let got = releases_what_it_sounds(
        || {
            let mut timeline = Timeline::default();
            // Two notes longer than the test, the damper down and the volume moved.
            timeline.packets = [on(60, 100), on(64, 100), cc(64, 127), cc(7, 20)]
                .into_iter()
                .map(|packet| (Beat::ZERO, packet))
                .collect();
            let clip = ClipTimeline::try_from(&timeline).unwrap();
            Box::new(ClipPlayer::new(&playing(), clip).0)
        },
        &[],
        2,
    );
    assert_eq!((got.over_the_wire, got.at_the_end), (2, 2));
    // The pedal is lifted; the volume keeps no note sounding and stays.
    assert_eq!(got.others, [vec![cc(64, 0)], vec![cc(64, 0)]]);
}
