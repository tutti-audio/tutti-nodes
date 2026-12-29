//! What each node gives in a graph, between an inlet and a tap, with its settings written while it
//! runs.

use tutti_nodes_contract::midi::note_number;
use tutti_nodes_midi::{
    Arpeggiator, ChannelMap, Kind, MidiDelay, MidiFilter, NoteRepeat, Pass, Routes, Set,
    SyncedNoteLosses, Transpose, VelocityCurve, VelocityLaw,
};
use tutti_ump::midi1::channel_voice;
use tutti_ump::{Address, Group, Message, Ump, midi1::MidiChannel};
use tutti_units::{Hz, Losses, Seconds, Semitones, Velocity};

use crate::support::{Chain, cc, channel, off, on, on2, one, seven};

#[test]
fn a_note_off_ends_what_its_note_on_started_after_the_shift_changed_in_a_graph() {
    let (node, controls) = Transpose::new(Semitones::new(2.0));
    let mut chain = Chain::new(vec![Box::new(node)], 64);
    chain.send(10, on(60, 100));
    assert_eq!(chain.render(1), [(10, on(62, 100))]);
    controls.semitones.store(Semitones::new(-7.0));
    // Silent blocks, in which the node is skipped.
    assert_eq!(chain.render(4), []);
    chain.send(2_600, on(65, 90));
    chain.send(2_700, off(60));
    chain.send(2_800, off(65));
    assert_eq!(
        chain.render(1),
        [(2_600, on(58, 90)), (2_700, off(62)), (2_800, off(58))]
    );
    assert_eq!(controls.losses().notes, Losses::ZERO);
}

#[test]
fn a_fractional_shift_is_rounded_to_the_nearest_semitone() {
    let (node, controls) = Transpose::new(Semitones::new(1.6));
    let mut chain = Chain::new(vec![Box::new(node)], 64);
    chain.send(0, on(60, 1));
    assert_eq!(chain.render(1), [(0, on(62, 1))]);
    controls.semitones.store(Semitones::new(1.4));
    chain.send(600, on(70, 1));
    assert_eq!(chain.render(1), [(600, on(71, 1))]);
}

#[test]
fn a_note_keeps_its_route_in_a_graph_and_its_messages_go_with_it() {
    let to = |number| Routes::identity().with(channel(0), channel(number));
    let (node, controls) = ChannelMap::new(to(3));
    let mut chain = Chain::new(vec![Box::new(node)], 64);
    chain.send(1, on(60, 100));
    assert_eq!(chain.render(1), [(1, moved(3, on_voice(60)))]);
    controls.routes.set(to(9));
    let pressure = channel_voice::Message::PolyphonicKeyPressure {
        note: note_number(60),
        pressure: seven(50),
    };
    chain.send(600, one(0, pressure));
    chain.send(601, off(60));
    chain.send(602, on(61, 100));
    assert_eq!(
        chain.render(1),
        [
            (600, one(3, pressure)),
            (601, moved(3, off_voice(60))),
            (602, moved(9, on_voice(61))),
        ]
    );
}

fn on_voice(key: u8) -> channel_voice::Message {
    channel_voice::Message::note_on(note_number(key), seven(100))
}

fn off_voice(key: u8) -> channel_voice::Message {
    channel_voice::Message::note_off(note_number(key), seven(64))
}

fn moved(number: u8, voice: channel_voice::Message) -> Ump {
    one(number, voice)
}

#[test]
fn a_filter_passes_the_note_off_of_a_note_it_kept_in_a_graph() {
    let above = |key| Pass {
        low: note_number(key),
        ..Pass::default()
    };
    let (node, controls) = MidiFilter::new(above(60));
    let mut chain = Chain::new(vec![Box::new(node)], 64);
    chain.send(1, on(64, 100));
    chain.send(2, on(40, 100));
    assert_eq!(chain.render(1), [(1, on(64, 100))]);
    controls.pass.set(above(100));
    chain.send(600, off(64));
    chain.send(601, off(40));
    chain.send(602, on(64, 100));
    assert_eq!(chain.render(1), [(600, off(64))]);
    // Note 40 and the second note 64.
    assert_eq!(controls.losses().unmapped, Losses::lost(2));
    let none = Pass {
        kinds: Set::from_iter([Kind::Note]),
        ..Pass::default()
    };
    controls.pass.set(none);
    chain.send(1_100, cc(1, 5));
    chain.send(1_101, on(64, 100));
    assert_eq!(chain.render(1), [(1_101, on(64, 100))]);
    let elsewhere = Pass {
        channels: Set::from_iter([MidiChannel::new(1).unwrap()]),
        ..Pass::default()
    };
    controls.pass.set(elsewhere);
    chain.send(1_600, on(70, 100));
    assert_eq!(chain.render(1), []);
}

#[test]
fn a_note_off_with_no_note_on_is_counted_and_not_sent() {
    let (node, controls) = Transpose::new(Semitones::new(0.0));
    let mut chain = Chain::new(vec![Box::new(node)], 64);
    chain.send(0, off(60));
    assert_eq!(chain.render(1), []);
    assert_eq!(controls.losses().unmatched_note_offs, Losses::lost(1));
}

#[test]
fn a_note_past_the_capacity_is_refused_and_counted() {
    let (node, controls) = Transpose::new(Semitones::new(0.0));
    let mut chain = Chain::new(vec![Box::new(node.with_capacity(1))], 64);
    chain.send(0, on(60, 1));
    chain.send(1, on(61, 1));
    assert_eq!(chain.render(1), [(0, on(60, 1))]);
    assert_eq!(controls.losses().notes, Losses::refused(1));
}

/// Three short notes each ended by All Notes Off, in one block: nine events out, where the rate of
/// one for each event in and one for the note kept is seven. The third Note On is the last to fit,
/// so its Note Off waits for the next block.
#[test]
fn a_refused_note_off_keeps_the_node_awake_until_it_is_sent() {
    let (node, controls) = Transpose::new(Semitones::new(0.0));
    // A source of 6 events declares 6, and the node 7.
    let events = (0..3)
        .flat_map(|k| [(2 * k, on(60, 1)), (2 * k + 1, cc(123, 0))])
        .collect();
    let mut chain = Chain::sending(vec![Box::new(node.with_capacity(1))], events);
    let heard = chain.render(8);
    let count = |packet: Ump| heard.iter().filter(|(_, e)| *e == packet).count();
    let zero_velocity_off = off(60);
    // Every Note On that went out has its Note Off, the last one late.
    assert_eq!(count(on(60, 1)), 3, "{heard:?}");
    assert_eq!(count(zero_velocity_off), 3, "{heard:?}");
    assert_eq!(heard.last(), Some(&(512, zero_velocity_off)));
    // The third All Notes Off is refused, and its Note Off is late.
    assert_eq!(
        controls.losses().notes,
        Losses::refused(1) + Losses::late(1)
    );
}

#[test]
fn a_velocity_curve_keeps_each_protocol_to_its_meaning_of_zero() {
    let fixed = VelocityLaw::Fixed(Velocity::new(0.0).unwrap());
    let (node, controls) = VelocityCurve::new(fixed);
    let mut chain = Chain::new(vec![Box::new(node)], 64);
    chain.send(1, on(60, 100));
    chain.send(2, on(60, 0));
    chain.send(3, on2(61, 40_000));
    chain.send(4, off(60));
    assert_eq!(
        chain.render(1),
        [
            (1, on(60, 1)),
            (2, on(60, 0)),
            (3, on2(61, 0)),
            (4, off(60))
        ]
    );
    controls
        .law
        .set(VelocityLaw::Fixed(Velocity::new(1.0).unwrap()));
    chain.send(1_000, on2(61, 0));
    assert_eq!(chain.render(1), [(1_000, on2(61, u16::MAX))]);
    assert_eq!(controls.losses(), Losses::ZERO);
}

/// A Note Off on the second Group, which a node that plays in steps passes on as it came.
fn off_of_another_group() -> Ump {
    let address = Address {
        group: Group::new(1).unwrap(),
        channel: MidiChannel::MIN,
    };
    let off = channel_voice::Message::note_off(note_number(60), seven(64));
    Message::midi1(address, off).into()
}

/// Two keys on a node with room for one, and a Note Off with no Note On.
fn step_losses(node: Box<dyn tutti_graph::Node<f32>>, losses: impl Fn() -> SyncedNoteLosses) {
    let mut chain = Chain::new(vec![node], 64);
    chain.send(1, on(60, 100));
    chain.send(2, on(64, 100));
    chain.send(3, off_of_another_group());
    chain.render(1);
    let losses = losses();
    assert_eq!(losses.notes, Losses::evicted(1));
    assert_eq!(losses.unmapped, Losses::ZERO);
    assert_eq!(losses.unmatched_note_offs, Losses::lost(1));
    assert_eq!(losses.transport, Losses::ZERO);
}

#[test]
fn an_arpeggiator_counts_an_evicted_key_and_a_note_off_with_no_note_on() {
    let (node, controls) = Arpeggiator::free(Hz::new(8.0), 1);
    step_losses(Box::new(node.with_capacity(1)), move || controls.losses());
}

#[test]
fn a_note_repeat_counts_an_evicted_key_and_a_note_off_with_no_note_on() {
    let (node, controls) = NoteRepeat::free(Hz::new(8.0));
    step_losses(Box::new(node.with_capacity(1)), move || controls.losses());
}

#[test]
fn a_midi_delay_counts_the_echoes_past_its_room_and_a_note_off_with_no_note_on() {
    let (node, controls) = MidiDelay::free(Seconds::new(0.25));
    controls.repeats.store(3);
    // Room for the Note On and Note Off of one echo.
    let mut chain = Chain::new(vec![Box::new(node.with_capacity(2))], 64);
    chain.send(1, on(60, 100));
    chain.send(2, off(61));
    chain.render(1);
    let losses = controls.losses();
    assert_eq!(losses.notes, Losses::refused(2));
    assert_eq!(losses.unmapped, Losses::ZERO);
    assert_eq!(losses.unmatched_note_offs, Losses::lost(1));
    assert_eq!(losses.transport, Losses::ZERO);
}
