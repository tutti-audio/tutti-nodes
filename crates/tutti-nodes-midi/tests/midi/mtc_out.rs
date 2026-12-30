//! `MtcOut`: the contract, and what a published transport gives in a graph.

use arc_lend::Publisher;
use tutti_buffers::Float;
use tutti_graph_contract::{
    Gap, Instance, change_while_skipped_is_heard, events_stay_within_the_declared_rate,
    f32_agrees_with_f64, output_does_not_depend_on_the_cut, process_does_not_allocate,
};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::midi::EVENTS_ONLY;
use tutti_nodes_contract::song_at;
use tutti_nodes_midi::MtcOut;
use tutti_nodes_midi::tutti_universal_sysex::mtc::{Rate, TimeCode};
use tutti_ump::midi1::system::{Common, Message as System};
use tutti_ump::{Form, Message, Ump};
use tutti_units::SampleRate;

use crate::support::Chain;
use crate::time::{playing, session, stopped};

fn origin() -> TimeCode {
    TimeCode::from_frame_count(0, Rate::Fps25)
}

fn played<F: Float>() -> Instance<F> {
    Instance::new(MtcOut::new(session(), origin()).0)
}

#[test]
fn an_mtc_out_cuts_allocates_and_keeps_its_rate() {
    // The transport of `session` wraps every 12 000 frames: a Full Message each time.
    let config = RenderConfig::default();
    output_does_not_depend_on_the_cut(played::<f32>, EVENTS_ONLY, config).unwrap();
    process_does_not_allocate(played::<f32>, EVENTS_ONLY, config).unwrap();
    process_does_not_allocate(played::<f64>, EVENTS_ONLY, config).unwrap();
    events_stay_within_the_declared_rate(played::<f64>, EVENTS_ONLY, config).unwrap();
    f32_agrees_with_f64(played::<f32>, played::<f64>, EVENTS_ONLY, config, None, 0.0).unwrap();
}

#[test]
fn an_mtc_out_sleeps_while_stopped_and_a_published_play_wakes_it() {
    change_while_skipped_is_heard(
        || {
            let session = Publisher::new(stopped());
            let (node, _) = MtcOut::new(&session, origin());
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
fn a_transport_of_another_rate_stops_the_time_code_with_a_nak() {
    let session = Publisher::new(playing());
    let (node, _) = MtcOut::new(&session, origin());
    let mut chain = Chain::new(vec![Box::new(node)], 16);
    assert!(!chain.render(3).is_empty());
    session.publish(song_at(120.0, SampleRate::HZ_44100));
    let heard = read(&chain.render(20));
    assert_eq!(heard, [(1_536, vec![0x7E, 0x7F, 0x7E, 0x00])]);
}

/// Each packet as a Quarter Frame's data byte, or the bytes of its part of a System Exclusive
/// message.
fn read(heard: &[(u64, Ump)]) -> Vec<(u64, Vec<u8>)> {
    heard
        .iter()
        .map(|&(at, packet)| {
            let bytes = match packet.decode() {
                Ok(Message::System(_, System::Common(Common::QuarterFrame(quarter)))) => {
                    vec![quarter.data().get()]
                }
                Ok(Message::SysEx7(_, part)) => {
                    assert_ne!(part.form(), Form::Continue);
                    part.payload().data().map(|byte| byte.get()).collect()
                }
                other => panic!("{other:?}"),
            };
            (at, bytes)
        })
        .collect()
}

#[test]
fn a_published_transport_starts_and_stops_the_time_code_in_a_graph() {
    let session = Publisher::new(stopped());
    let (node, readings) = MtcOut::new(&session, origin());
    let mut chain = Chain::new(vec![Box::new(node)], 16);
    assert_eq!(chain.render(20), []);
    // Play is read at frame 10 240, on beat 0.4267: frame 5 of the time code.
    session.publish(playing());
    let heard = read(&chain.render(3));
    assert_eq!(heard[0], (10_240, vec![0x7F, 0x7F, 0x01, 0x01, 0x20, 0x00]));
    assert_eq!(heard[1], (10_240, vec![0x00, 0x05]));
    // Frame 6 starts at 11 520.
    assert_eq!(heard[2], (11_520, vec![0x06]));
    session.publish(stopped());
    let heard = read(&chain.render(20));
    assert_eq!(heard, [(11_776, vec![0x7E, 0x7F, 0x7E, 0x00])]);
    assert_eq!(readings.losses().messages.total(), 0);
}
