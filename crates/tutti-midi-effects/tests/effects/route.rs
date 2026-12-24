//! [`ChannelMap`] and [`MidiFilter`].

use assert_no_alloc::assert_no_alloc;
use tutti_midi_effects::{ChannelMap, Counts, Kind, MidiFilter, NoteEffect, NoteMap, Pass, Routes};
use tutti_midi_set::Set;
use tutti_midi1::channel_voice;
use tutti_midi1::{U7, system};
use tutti_ump::midi2::{ChannelVoice, ControlValue};
use tutti_ump::sysex7;
use tutti_ump::{Address, Form, Group, Message, Ump};

use crate::common::*;

fn address(group: u8, chan: u8) -> Address {
    Address {
        group: Group::new(group).unwrap(),
        channel: channel(chan),
    }
}

fn note_on(at: Address, n: u8) -> Ump {
    Ump::from(Message::midi1(
        at,
        channel_voice::Message::note_on(note(n), U7::new(100).unwrap()),
    ))
}

fn note_off(at: Address, n: u8) -> Ump {
    Ump::from(Message::midi1(
        at,
        channel_voice::Message::note_off(note(n), U7::new(30).unwrap()),
    ))
}

fn feed<M: NoteMap>(effect: &mut NoteEffect<M>, packets: &[Ump]) -> Vec<Ump> {
    let mut out = Vec::with_capacity(64);
    for &packet in packets {
        assert_no_alloc(|| {
            effect.receive(packet, |p| {
                out.push(p);
                true
            });
        });
    }
    out
}

#[test]
fn a_note_stays_on_the_channel_it_started_on_after_the_route_changed() {
    let from = address(0, 0);
    let first = address(2, 5);
    let second = address(3, 6);
    let mut map = ChannelMap::new(8, Routes::identity().with(from, first));
    let bend = |at| {
        Ump::from(Message::midi2(
            at,
            ChannelVoice::PerNotePitchBend {
                note: note(60),
                value: tutti_ump::midi2::BendValue::CENTER,
            },
        ))
    };
    let volume = |at| {
        Ump::from(Message::midi2(
            at,
            ChannelVoice::control_change(
                tutti_midi1::control_change::ControllerNumber::CHANNEL_VOLUME,
                ControlValue::new(1),
            ),
        ))
    };
    assert_eq!(feed(&mut map, &[note_on(from, 60)]), [note_on(first, 60)]);
    map.set_settings(Routes::identity().with(from, second));
    assert_eq!(
        feed(&mut map, &[bend(from), volume(from), note_off(from, 60)]),
        // The note's messages go where it went, the channel's where the route now says.
        [bend(first), volume(second), note_off(first, 60)]
    );
    // A channel with no route of its own keeps its address.
    let other = address(1, 1);
    assert_eq!(feed(&mut map, &[note_on(other, 1)]), [note_on(other, 1)]);
    assert_eq!(Routes::default().to(from), from);
}

#[test]
fn two_channels_routed_to_one_share_its_notes() {
    let (a, b) = (address(0, 0), address(0, 1));
    let mut map = ChannelMap::new(8, Routes::identity().with(b, a));
    assert_eq!(
        feed(&mut map, &[note_on(a, 60), note_on(b, 60), note_off(a, 60)]),
        [note_on(a, 60), note_on(a, 60)]
    );
    assert_eq!(map.counts().collisions, 1);
    assert_eq!(
        feed(&mut map, &[note_off(b, 60)]),
        [note_off(a, 60), note_off(a, 60)]
    );
}

#[test]
fn a_split_keeps_its_keys_with_their_messages() {
    let at = address(0, 0);
    let pressure = |n| {
        Ump::from(Message::midi1(
            at,
            channel_voice::Message::PolyphonicKeyPressure {
                note: note(n),
                pressure: U7::new(1).unwrap(),
            },
        ))
    };
    let right = Pass {
        low: note(60),
        high: note(72),
        ..Pass::default()
    };
    let mut filter = MidiFilter::new(8, right);
    let input = [59, 60, 72, 73].map(|n| note_on(at, n));
    assert_eq!(
        feed(&mut filter, &input),
        [note_on(at, 60), note_on(at, 72)]
    );
    assert_eq!(
        feed(&mut filter, &[pressure(59), pressure(60)]),
        [pressure(60)]
    );
    // The split moves: what started still ends, and what did not start has no Note Off.
    filter.set_settings(Pass {
        low: note(0),
        high: note(59),
        ..Pass::default()
    });
    let offs = [59, 60, 72, 73].map(|n| note_off(at, n));
    assert_eq!(
        feed(&mut filter, &offs),
        [note_off(at, 60), note_off(at, 72)]
    );
    assert_eq!(
        filter.counts(),
        Counts {
            dropped_notes: 2,
            dropped_messages: 1,
            ..Counts::default()
        }
    );
}

#[test]
fn a_filter_keeps_the_groups_channels_and_kinds_it_names() {
    let (kept, other_group, other_channel) = (address(1, 2), address(0, 2), address(1, 3));
    let control = |at| {
        Ump::from(Message::midi1(
            at,
            channel_voice::Message::ControlChange {
                controller: tutti_midi1::control_change::ControllerNumber::CHANNEL_VOLUME,
                value: U7::new(3).unwrap(),
            },
        ))
    };
    let clock = |group| {
        Ump::from(Message::System(
            group,
            system::Message::RealTime(system::RealTime::TimingClock),
        ))
    };
    let exclusive = Ump::from(Message::SysEx7(
        kept.group,
        sysex7::Packet::new(Form::Complete, &[1, 2]).unwrap(),
    ));
    let utility = Ump::masked([0x0020_1234, 0, 0, 0]);
    let input = [
        note_on(kept, 60),
        control(kept),
        control(other_group),
        control(other_channel),
        note_on(other_channel, 61),
        clock(kept.group),
        clock(other_group.group),
        exclusive,
        utility,
    ];
    let pass = Pass {
        groups: [kept.group].into_iter().collect(),
        channels: [kept.channel].into_iter().collect(),
        ..Pass::default()
    };
    let mut filter = MidiFilter::new(8, pass);
    assert_eq!(
        feed(&mut filter, &input),
        [
            note_on(kept, 60),
            control(kept),
            clock(kept.group),
            exclusive,
            utility
        ]
    );
    // Notes and clocks only.
    filter.set_settings(Pass {
        kinds: [Kind::Note, Kind::System].into_iter().collect::<Set<_>>(),
        ..pass
    });
    assert_eq!(
        feed(&mut filter, &input),
        [note_on(kept, 60), clock(kept.group), utility]
    );
    // No notes. Note 60 was struck twice above: both still end, with the second of its Note
    // Offs.
    filter.set_settings(Pass {
        kinds: Set::default(),
        ..pass
    });
    assert_eq!(
        feed(&mut filter, &[note_on(kept, 62), control(kept), utility]),
        [utility]
    );
    let offs = [62, 60].map(|n| note_off(kept, n));
    assert_eq!(feed(&mut filter, &offs), []);
    assert_eq!(
        feed(&mut filter, &[note_off(kept, 60)]),
        [note_off(kept, 60), note_off(kept, 60)]
    );
}
