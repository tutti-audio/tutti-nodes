//! `ClockOut`: the contract, and what a published transport gives in a graph.

use arc_lend::Publisher;
use tutti_buffers::Float;
use tutti_graph_contract::{
    Gap, Instance, change_while_skipped_is_heard, events_stay_within_the_declared_rate,
    f32_agrees_with_f64, output_does_not_depend_on_the_cut, process_does_not_allocate,
};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
use tutti_nodes_contract::midi::EVENTS_ONLY;
use tutti_nodes_midi::ClockOut;
use tutti_nodes_midi::tutti_timeline::{Playback, Transport};
use tutti_tempo::TempoMap;
use tutti_ump::midi1::U14;
use tutti_ump::midi1::system::{Common, Message as System, RealTime};
use tutti_ump::{Group, Message, Ump};
use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};

use crate::support::Chain;
use crate::time::{playing, session, stopped};

fn played<F: Float>() -> Instance<F> {
    Instance::new(ClockOut::new(session()).0)
}

fn system(message: System) -> Ump {
    Message::System(Group::MIN, message).into()
}

fn real_time(message: RealTime) -> Ump {
    system(System::RealTime(message))
}

fn pointer(midi_beats: u16) -> Ump {
    let midi_beats = U14::new(midi_beats).unwrap();
    system(System::Common(Common::SongPositionPointer(midi_beats)))
}

#[test]
fn a_clock_out_cuts_allocates_and_keeps_its_rate() {
    // The transport of `session` wraps every 12 000 frames: a Stop and a Start each time.
    let config = RenderConfig::default();
    output_does_not_depend_on_the_cut(played::<f32>, EVENTS_ONLY, config).unwrap();
    process_does_not_allocate(played::<f32>, EVENTS_ONLY, config).unwrap();
    process_does_not_allocate(played::<f64>, EVENTS_ONLY, config).unwrap();
    events_stay_within_the_declared_rate(played::<f64>, EVENTS_ONLY, config).unwrap();
    f32_agrees_with_f64(played::<f32>, played::<f64>, EVENTS_ONLY, config, None, 0.0).unwrap();
}

#[test]
fn a_clock_out_sleeps_while_stopped_and_a_published_play_wakes_it() {
    change_while_skipped_is_heard(
        || {
            let session = Publisher::new(stopped());
            let (node, _) = ClockOut::new(&session);
            (Instance::<f64>::new(node), move || {
                session.publish(playing())
            })
        },
        EVENTS_ONLY,
        RenderConfig::default(),
        Gap::new(200),
        0.0,
    )
    .unwrap();
}

#[test]
fn a_published_transport_starts_and_stops_the_clocks_in_a_graph() {
    let session = Publisher::new(stopped());
    let (node, readings) = ClockOut::new(&session);
    let mut chain = Chain::new(vec![Box::new(node)], 16);
    assert_eq!(chain.render(20), []);
    // Play is read at frame 10 240, on beat 0.4267: the next sixteenth is 2, at frame 12 000.
    session.publish(playing());
    assert_eq!(
        chain.render(6),
        [
            (10_240, pointer(2)),
            (10_240, real_time(RealTime::Continue)),
            // The loop is half a beat: its wrap on frame 12 000 locates beat 0.
            (12_000, real_time(RealTime::Stop)),
            (12_000, real_time(RealTime::Start)),
            (12_048, real_time(RealTime::TimingClock)),
            (13_000, real_time(RealTime::TimingClock)),
        ]
    );
    // The stop is read at frame 13 312.
    session.publish(stopped());
    assert_eq!(chain.render(20), [(13_312, real_time(RealTime::Stop))]);
    assert_eq!(readings.losses().messages.total(), 0);
    assert_eq!(readings.losses().unplaced.total(), 0);
}

#[test]
fn a_clock_out_reads_the_transport_at_its_output_frame() {
    let (mut node, _) = ClockOut::new(session());
    let mut rig = NodeRig::<f32>::prepare(&mut node, RenderConfig::default()).unwrap();
    let [output] = rig.declaration().event_outputs().indices().unwrap();
    // The block starts at frame 2 000, and what the node writes comes out 1 000 frames on.
    let comes_out = OutputFrame::new(
        Frame::new(2_000),
        Alignment::new(Samples::new(1_000)),
        Arrival::new(Samples::ZERO),
    );
    rig.run(Samples::new(512), comes_out).unwrap();
    // Frame 3 000 is three Clocks in, inside the first sixteenth: the pointer is 1.
    let out: Vec<_> = rig
        .event_output(output)
        .events(Samples::new(512))
        .iter()
        .map(|e| (e.offset.get(), *e.value))
        .collect();
    assert_eq!(out, [(0, pointer(1)), (0, real_time(RealTime::Continue))]);
}

/// A latency that grows while the song plays moves the node's output frame on: the Clocks go on,
/// and on the next quarter note the receivers are told the place, not left behind by the Clocks
/// passed over.
#[test]
fn a_latency_that_grows_under_a_clock_out_sends_the_place_again() {
    let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    let max_block = Samples::new(512);
    // No loop: the quarter note after frame 5 120 is at frame 24 000.
    let playing = Transport::new(tempo, Default::default(), SampleRate::HZ_48000, max_block)
        .with_playback(Playback::Playing {
            since: Frame::ZERO,
            from: Beat::ZERO,
        })
        .unwrap();
    let (mut node, _) = ClockOut::new(Publisher::new(playing));
    let mut rig = NodeRig::<f32>::prepare(&mut node, RenderConfig::default()).unwrap();
    let [output] = rig.declaration().event_outputs().indices().unwrap();
    let mut run = |start: u64| {
        let at = OutputFrame::new(
            Frame::new(start),
            Alignment::new(Samples::ZERO),
            Arrival::new(Samples::ZERO),
        );
        rig.run(Samples::new(512), at).unwrap();
        let events = rig.event_output(output).events(Samples::new(512));
        events.iter().map(|e| *e.value).collect::<Vec<_>>()
    };
    run(0);
    assert_eq!(run(512), [real_time(RealTime::TimingClock)]);
    // 4 096 frames on, past the Clocks of four lines, and on to the quarter note at 24 000.
    let out: Vec<_> = (10..50).flat_map(|block| run(block * 512)).collect();
    let stop = out.iter().position(|m| *m == real_time(RealTime::Stop));
    let stop = stop.expect("no Stop");
    // The eighteen lines from frame 6 000 go by first, and the one at 24 000 sends its pointer.
    assert_eq!(out[..stop], [real_time(RealTime::TimingClock); 18]);
    let again = [
        real_time(RealTime::Stop),
        pointer(4),
        real_time(RealTime::Continue),
    ];
    assert_eq!(out[stop..stop + 3], again, "{out:?}");
}

/// A Song Position Pointer has 14 bits of sixteenth notes: none reaches beat 10 000.
#[test]
fn a_start_past_the_last_song_position_is_counted_as_unplaced() {
    let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    let far = Transport::new(
        tempo,
        Default::default(),
        SampleRate::HZ_48000,
        Samples::new(512),
    )
    .with_playback(Playback::Playing {
        since: Frame::ZERO,
        from: Beat::new(10_000.0),
    })
    .unwrap();
    let (node, readings) = ClockOut::new(Publisher::new(far));
    let mut chain = Chain::new(vec![Box::new(node)], 16);
    chain.render(1);
    assert_eq!(readings.losses().unplaced.total(), 1);
    assert_eq!(readings.losses().messages.total(), 0);
}
