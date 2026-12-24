//! `ClipPlayer`: the contract, and what a published transport and clip give in a graph.

use tutti_buffers::Float;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
use tutti_midi_nodes_event::tutti_midi_file::clip::Timeline;
use tutti_midi_nodes_event::{ClipPlayer, ClipTimeline, Publisher};
use tutti_nodes_contract::midi::EVENTS_ONLY;
use tutti_nodes_contract::{
    Instance, SkipWrite, events_stay_within_the_declared_rate, f32_agrees_with_f64,
    output_does_not_depend_on_the_cut, process_does_not_allocate, write_while_skipped_is_heard,
};
use tutti_ump::Ump;
use tutti_units::{Beat, Frame, Samples};

use crate::support::{Chain, cc, off};
use crate::time::{playing, session, stopped};

/// Notes and controllers along the loop of `session`, half a beat or 12 000 frames: one note
/// goes on past its end.
fn clip() -> ClipTimeline {
    at_beats([
        (0.0, cc(7, 90)),
        (0.001, on(60)),
        (0.002, cc(1, 40)),
        (0.01, off(60)),
        (0.02, cc(64, 127)),
        (0.49, on(62)),
        (0.75, off(62)),
    ])
}

/// A clip of packets at their beats.
fn at_beats(packets: impl IntoIterator<Item = (f64, Ump)>) -> ClipTimeline {
    let mut timeline = Timeline::default();
    timeline.packets = packets
        .into_iter()
        .map(|(beat, packet)| (Beat::new(beat), packet))
        .collect();
    ClipTimeline::try_from(&timeline).unwrap()
}

fn on(key: u8) -> Ump {
    crate::support::on(key, 100)
}

fn played<F: Float>() -> Instance<F> {
    Instance::new(ClipPlayer::new(&session(), clip()).0)
}

#[test]
fn a_clip_player_cuts_allocates_and_keeps_its_rate() {
    let config = RenderConfig::default();
    output_does_not_depend_on_the_cut(played::<f32>, EVENTS_ONLY, config);
    process_does_not_allocate(played::<f32>, EVENTS_ONLY, config);
    process_does_not_allocate(played::<f64>, EVENTS_ONLY, config);
    events_stay_within_the_declared_rate(played::<f64>, EVENTS_ONLY, config);
    f32_agrees_with_f64(played::<f32>, played::<f64>, EVENTS_ONLY, config, 0.0);
}

#[test]
fn a_clip_player_sleeps_while_stopped_and_a_published_play_wakes_it() {
    write_while_skipped_is_heard(
        || {
            let session = Publisher::new(stopped());
            let (node, _) = ClipPlayer::new(&session, clip());
            (Instance::<f64>::new(node), move || {
                session.publish(playing())
            })
        },
        EVENTS_ONLY,
        RenderConfig::default(),
        SkipWrite::new(200),
        0.0,
    );
}

#[test]
fn a_published_clip_is_swapped_in_a_graph_and_a_stop_ends_its_notes() {
    let session = Publisher::new(playing());
    let first = at_beats([(0.0, on(60))]);
    let (node, controls) = ClipPlayer::new(&session, first);
    let mut chain = Chain::new(vec![Box::new(node)], 16);
    assert_eq!(chain.render(4), [(0, on(60))]);
    // Frame 2 048: the note of the first clip ends, and the second one plays from here.
    let second = at_beats([(0.125, on(64))]);
    controls.clip.publish(second);
    let heard = chain.render(6);
    let ends: Vec<u64> = heard
        .iter()
        .filter(|e| e.1.decode().unwrap().ended_note().is_some())
        .map(|e| e.0)
        .collect();
    assert_eq!(ends, [2_048]);
    assert_eq!(heard.last(), Some(&(3_000, on(64))));
    // The stop is read at frame 5 120.
    session.publish(stopped());
    let heard = chain.render(4);
    assert_eq!(heard.len(), 1);
    assert_eq!(heard[0].0, 5_120);
    assert!(heard[0].1.decode().unwrap().ended_note().is_some());
    assert_eq!(controls.readings.losses.get().total(), 0);
}

#[test]
fn a_clip_player_counts_what_is_past_its_rate_and_sends_the_note_offs_later() {
    let events = (0..8u8)
        .map(|key| (0.0, on(60 + key)))
        .chain((0..8u8).map(|key| (0.0, off(60 + key))));
    let session = session();
    let (node, controls) = ClipPlayer::new(&session, at_beats(events));
    let mut chain = Chain::new(vec![Box::new(node.with_events(8))], 16);
    let heard = chain.render(2);
    assert_eq!(heard.len(), 16);
    assert!(heard[8..].iter().all(|e| e.0 == 512), "{heard:?}");
    assert_eq!(controls.readings.losses.get().total(), 8);
}

#[test]
fn a_clip_player_reads_the_transport_at_its_output_frame() {
    let clip = at_beats([(0.125, on(60))]);
    let (mut node, _) = ClipPlayer::new(&session(), clip);
    let mut rig = NodeRig::<f32>::prepare(&mut node, RenderConfig::default()).unwrap();
    let [output] = rig.declaration().event_outputs().indices().unwrap();
    // The block starts at frame 2 000, and what the node writes comes out 900 frames on.
    let comes_out = OutputFrame::new(
        Frame::new(2_000),
        Alignment::new(Samples::new(900)),
        Arrival::new(Samples::ZERO),
    );
    rig.run(Samples::new(512), comes_out).unwrap();
    // Beat 0.125 is frame 3 000, 100 into the block.
    let out: Vec<_> = rig
        .event_output(output)
        .events(Samples::new(512))
        .iter()
        .map(|e| (e.offset.get(), *e.value))
        .collect();
    assert_eq!(out, [(100, on(60))]);
}
