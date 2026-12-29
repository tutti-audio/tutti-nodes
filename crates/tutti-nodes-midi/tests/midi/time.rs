//! The nodes that play in time, under a published transport.

use arc_lend::Publisher;
use tutti_events::Timed;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
use tutti_graph_transport::HostTransportWriter;
use tutti_nodes_midi::tutti_timeline::{HostPosition, LoopRegion, Playback, Transport};
use tutti_nodes_midi::{Arpeggiator, MidiDelay, NoteRepeat};
use tutti_tempo::TempoMap;
use tutti_units::{Beat, BeatDuration, Bpm, Frame, Hz, SampleRate, Samples, Seconds};

use crate::support::{BLOCK, Chain, off, on};

/// 120 BPM at 48 kHz, 24 000 frames a beat, stopped on beat 0, with the loop of half a beat.
pub(crate) fn stopped() -> Transport {
    let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    let max_block = Samples::new(BLOCK);
    Transport::new(tempo, Default::default(), SampleRate::HZ_48000, max_block)
        .with_loop(LoopRegion::new(Beat::ZERO, Beat::new(0.5)))
        .unwrap()
}

/// [`stopped`], playing from beat 0 on frame 0.
pub(crate) fn playing() -> Transport {
    stopped()
        .with_playback(Playback::Playing {
            since: Frame::ZERO,
            from: Beat::ZERO,
        })
        .unwrap()
}

/// What a session publishes, playing.
pub(crate) fn session() -> Publisher<Transport> {
    Publisher::new(playing())
}

/// The frames of what `heard` holds, Note Ons and Note Offs apart.
fn frames(heard: &[(u64, tutti_ump::Ump)], started: bool) -> Vec<u64> {
    heard
        .iter()
        .filter(|(_, packet)| {
            let message = packet.decode().unwrap();
            if started {
                message.started_note().is_some()
            } else {
                message.ended_note().is_some()
            }
        })
        .map(|&(frame, _)| frame)
        .collect()
}

#[test]
fn a_synced_arpeggiator_in_a_graph_steps_on_the_transports_grid() {
    let (node, _) = Arpeggiator::synced(session(), BeatDuration::new(0.125), 1);
    let mut chain = Chain::new(vec![Box::new(node)], 16);
    chain.send(10, on(60, 100));
    let heard = chain.render(40);
    // A line every 3 000 frames, through the wrap of the loop at 12 000.
    assert_eq!(
        frames(&heard, true),
        [3_000, 6_000, 9_000, 12_000, 15_000, 18_000]
    );
}

#[test]
fn a_published_transport_wakes_and_stops_a_synced_node() {
    let session = Publisher::new(stopped());
    let (node, _) = NoteRepeat::synced(&session, BeatDuration::new(0.125));
    let mut chain = Chain::new(vec![Box::new(node)], 16);
    chain.send(0, on(60, 100));
    // Stopped, the key is not struck.
    assert_eq!(frames(&chain.render(20), true), [0u64; 0]);
    // Play starts while the node sleeps, at frame 10 240: the next line is at 12 000.
    session.publish(playing());
    assert_eq!(frames(&chain.render(6), true), [12_000]);
    // The stop comes at frame 13 312, inside the note's gate.
    session.publish(stopped());
    let heard = chain.render(20);
    assert_eq!(frames(&heard, true), [0u64; 0]);
    assert_eq!(frames(&heard, false), [13_312]);
}

#[test]
fn a_synced_node_reads_the_transport_at_its_output_frame() {
    let (mut node, _) = Arpeggiator::synced(session(), BeatDuration::new(0.125), 1);
    let mut rig = NodeRig::<f32>::prepare(&mut node, RenderConfig::default()).unwrap();
    let [input] = rig.declaration().event_inputs().indices().unwrap();
    let [output] = rig.declaration().event_outputs().indices().unwrap();
    let slots = rig.event_input_mut(input);
    slots.clear();
    slots
        .events_mut(Samples::new(512))
        .push(Timed::new(Samples::ZERO, on(60, 100)))
        .unwrap();
    // The block starts at frame 2 000, and what the node writes comes out 1 000 frames on.
    let comes_out = OutputFrame::new(
        Frame::new(2_000),
        Alignment::new(Samples::new(1_000)),
        Arrival::new(Samples::ZERO),
    );
    rig.run(Samples::new(512), comes_out).unwrap();
    // It is frame 3 000, the second line: the block's first frame holds the step.
    let out = rig.event_output(output).events(Samples::new(512));
    assert_eq!(out.iter().next().map(|e| e.offset.get()), Some(0));
}

#[test]
fn free_nodes_play_at_their_rate_and_delay_in_a_graph() {
    let (arp, _) = Arpeggiator::free(Hz::new(10.0), 1);
    let (delay, _) = MidiDelay::free(Seconds::new(0.05));
    let mut chain = Chain::new(vec![Box::new(arp), Box::new(delay)], 16);
    chain.send(0, on(60, 100));
    chain.send(5_000, off(60));
    let heard = chain.render(40);
    // Steps at 0 and 4 800, each a half step long, and three echoes 2 400 frames apart.
    assert_eq!(
        frames(&heard, true),
        [0, 2_400, 4_800, 4_800, 7_200, 7_200, 9_600, 12_000]
    );
    assert_eq!(frames(&heard, false).len(), 8);
}

/// A graph in a plugin: the host says where it is before each block, and the steps are on its lines, across
/// its seek too.
#[test]
fn a_synced_arpeggiator_steps_on_the_grid_of_a_host() {
    let mut host = HostTransportWriter::new(SampleRate::HZ_48000, Samples::new(BLOCK));
    let (node, _) = Arpeggiator::synced(host.source(), BeatDuration::new(0.125), 1);
    let mut chain = Chain::new(vec![Box::new(node)], 16);
    chain.send(10, on(60, 100));
    // At 120 BPM a line is every 3 000 frames. From block 20, frame 10 240, the host is 1 000 frames
    // ahead of where it was, so the lines are 1 000 frames sooner.
    let heard = chain.render_with(36, |frame| {
        let seek = if frame.get() >= 20 * BLOCK as u64 {
            1_000
        } else {
            0
        };
        let position = HostPosition {
            playing: true,
            beat: Some(Beat::new((frame.get() + seek) as f64 / 24_000.0)),
            tempo: Bpm::new(120.0),
            ..HostPosition::default()
        };
        host.update(frame, position);
    });
    assert_eq!(
        frames(&heard, true),
        [3_000, 6_000, 9_000, 11_000, 14_000, 17_000]
    );
}
