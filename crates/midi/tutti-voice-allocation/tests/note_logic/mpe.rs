//! [`IdleLongest`] in the MPE sender. Channels are indices: Ch1 is 0.

use tutti_midi_ci_profiles::mpe::{Zone as ProfileZone, ZoneSet};
use tutti_midi1::MidiChannel;
use tutti_midi1::channel_voice::NoteNumber;
use tutti_mpe::profile::Zone as Span;
use tutti_mpe::sender::Sender;
use tutti_mpe::zone::MemberCount;
use tutti_ump::midi2::{Attribute, ChannelVoice, Velocity};
use tutti_ump::{Address, Group, Message};
use tutti_voicing::mpe::IdleLongest;

/// A zone whose Manager is `manager` and that has `members` Members, at the
/// Profile's 48 Hundred Cent Units (section 3.5).
fn zone(manager: u8, members: u8) -> ProfileZone {
    let span = Span::new(MidiChannel::new(manager).unwrap(), count(members)).unwrap();
    ProfileZone::new(span, ProfileZone::DEFAULT_RANGE)
}

/// A sender with one zone: the Manager Ch1 and `members` Members from Ch2.
fn sender(members: u8) -> Sender<ZoneSet<ProfileZone>, IdleLongest> {
    let mut sender = Sender::with_choice(IdleLongest);
    sender.set_layout(Group::MIN, Some(ZoneSet::single(zone(0, members))));
    sender
}

/// One with its first note played and ended, so the range is sent.
fn started(members: u8) -> Sender<ZoneSet<ProfileZone>, IdleLongest> {
    let mut sender = sender(members);
    feed(&mut sender, 0, note_on(0));
    feed(&mut sender, 0, note_off(0));
    sender
}

fn feed(
    sender: &mut Sender<ZoneSet<ProfileZone>, IdleLongest>,
    channel: u8,
    voice: ChannelVoice,
) -> Vec<(u8, ChannelVoice)> {
    let message =
        Message::Midi2ChannelVoice(Address::from(MidiChannel::new(channel).unwrap()), voice);
    let mut out = Vec::new();
    sender.feed(message.into(), |ump| match ump.decode() {
        Ok(Message::Midi2ChannelVoice(address, voice)) => out.push((address.channel.get(), voice)),
        other => panic!("not MIDI 2.0 voice: {other:?}"),
    });
    out
}

/// The Note Ons and Note Offs of `sent`.
fn notes(sent: &[(u8, ChannelVoice)]) -> Vec<(u8, ChannelVoice)> {
    let is_note = |v: &ChannelVoice| {
        matches!(
            v,
            ChannelVoice::NoteOn { .. } | ChannelVoice::NoteOff { .. }
        )
    };
    sent.iter().copied().filter(|(_, v)| is_note(v)).collect()
}

fn note_on(key: u8) -> ChannelVoice {
    ChannelVoice::NoteOn {
        note: NoteNumber::new(key).unwrap(),
        velocity: Velocity::CENTER,
        attribute: Attribute::NoAttributeData,
    }
}

fn note_off(key: u8) -> ChannelVoice {
    ChannelVoice::note_off(NoteNumber::new(key).unwrap(), Velocity::MIN)
}

fn count(members: u8) -> MemberCount {
    MemberCount::new(members).unwrap()
}

/// **Each note has its own Member until none is free**, and a freed Member is
/// taken again after the one idle longest.
/// Spec: m2-120/3.6.1#1, m2-104/d.4.1#1
#[test]
fn each_note_takes_the_member_idle_longest() {
    let mut s = sender(3);
    for (key, member) in [(60, 1), (64, 2)] {
        let sent = feed(&mut s, 0, note_on(key));
        assert_eq!(notes(&sent), [(member, note_on(key))]);
    }
    assert_eq!(feed(&mut s, 0, note_off(60)), [(1, note_off(60))]);
    for (key, member) in [(67, 3), (71, 1)] {
        let sent = feed(&mut s, 0, note_on(key));
        assert_eq!(notes(&sent), [(member, note_on(key))]);
    }
}

/// **With no unoccupied Member a new note shares one with an existing note** and
/// ends none. The section leaves the choice open; the fewest notes, then the one
/// given a note longest ago, is this sender's.
/// Spec: m2-120/3.6.1#2
#[test]
fn a_note_shares_the_least_loaded_member_when_none_is_free() {
    let mut s = started(2);
    let mut play = |key| notes(&feed(&mut s, 0, note_on(key)));
    assert_eq!(play(60), [(2, note_on(60))]);
    assert_eq!(play(64), [(1, note_on(64))]);
    // One each: the one given a note longest ago is Ch3.
    assert_eq!(play(67), [(2, note_on(67))]);
    assert_eq!(play(70), [(1, note_on(70))]);
    // Releasing one of Ch3's two leaves it the least loaded.
    assert_eq!(feed(&mut s, 0, note_off(60)), [(2, note_off(60))]);
    assert_eq!(notes(&feed(&mut s, 0, note_on(72))), [(2, note_on(72))]);
}

/// **A note shares no Member that plays its key while another does not**, since a
/// receiver would end both at one Note Off: Ch2 plays one note, key 60, and Ch3
/// two, so 60 from another source joins Ch3.
#[test]
fn a_note_does_not_share_a_member_that_plays_its_key() {
    let mut s = started(2);
    for key in [64, 60, 67] {
        feed(&mut s, 0, note_on(key)); // on Ch3, Ch2, Ch3
    }
    assert_eq!(notes(&feed(&mut s, 1, note_on(60))), [(2, note_on(60))]);
    assert_eq!(feed(&mut s, 1, note_off(60)), [(2, note_off(60))]);
    assert_eq!(feed(&mut s, 0, note_off(60)), [(1, note_off(60))]);
}
