//! `VoiceTable`: the allocator's commands carried out on preallocated slots.

use std::num::NonZeroUsize;

use assert_no_alloc::assert_no_alloc;
use tutti_midi1::MidiChannel;
use tutti_midi1::channel_voice::NoteNumber;
use tutti_midi1::control_change::ControllerNumber;
use tutti_mpe::zone::{Configuration, Kind, MemberCount};
use tutti_ump::midi2::{Attribute, ChannelVoice, ControlValue, Velocity};
use tutti_units::{Amplitude, Semitones};
use tutti_universal_sysex::{Addressed, gm};
use tutti_voice_allocation::{
    Glide, NoteStart, NoteVoice, Order, ReleasedOrder, Steal, VoiceConfig, VoicePitch, VoiceTable,
    Zones,
};

use super::support::{ALL, One, general_midi, note_on};

/// A voice that records what the table told it; its level is its key's
/// fraction of 127, so the quietest voice is the lowest key.
#[derive(Debug, Clone)]
struct Probe {
    key: u8,
    starts: u32,
    released: bool,
}

impl NoteVoice for Probe {
    type Context = ();

    fn start(&mut self, note: &NoteStart, _: &()) {
        self.key = note.key.get();
        self.starts += 1;
        self.released = false;
    }

    fn retarget(&mut self, pitch: VoicePitch, _: Velocity, _: ControlValue, _: Option<Glide>) {
        let key = pitch.key();
        self.key = key.get();
    }

    fn tune(&mut self, _: Semitones) {}

    fn release(&mut self, _: Velocity) {
        self.released = true;
    }

    fn damp(&mut self) {
        self.released = true;
    }

    fn level(&self) -> Amplitude {
        Amplitude::clamped(f64::from(self.key) / 127.0)
    }
}

fn table(polyphony: usize, steal: Steal) -> VoiceTable<Probe> {
    let rules = VoiceConfig::poly(NonZeroUsize::new(polyphony).unwrap()).with_steal(steal);
    VoiceTable::new(rules, || Probe {
        key: 0,
        starts: 0,
        released: false,
    })
}

fn send(table: &mut VoiceTable<Probe>, message: ChannelVoice) {
    table.receive(MidiChannel::new(0).unwrap(), message, &One, &());
}

fn note_off(key: u8) -> ChannelVoice {
    ChannelVoice::NoteOff {
        note: NoteNumber::new(key).unwrap(),
        velocity: Velocity::CENTER,
        attribute: Attribute::NoAttributeData,
    }
}

fn keys(table: &VoiceTable<Probe>) -> Vec<u8> {
    table.iter().map(|v| v.key).collect()
}

#[test]
fn a_note_on_starts_a_voice_in_a_free_slot() {
    let mut table = table(2, Steal::Never);
    assert!(table.is_empty());
    send(&mut table, note_on(60));
    send(&mut table, note_on(64));
    assert_eq!(keys(&table), [60, 64]);
    assert!(table.iter().all(|v| v.starts == 1 && !v.released));
}

#[test]
fn a_full_table_that_never_steals_drops_the_note() {
    let mut table = table(1, Steal::Never);
    send(&mut table, note_on(60));
    send(&mut table, note_on(64));
    assert_eq!(keys(&table), [60]);
}

#[test]
fn the_oldest_voice_gives_its_slot_to_the_new_note() {
    let mut table = table(2, Steal::By(Order::Oldest));
    send(&mut table, note_on(60));
    send(&mut table, note_on(64));
    send(&mut table, note_on(67));
    // Started order, the stolen slot reused: 60's voice now plays 67.
    assert_eq!(keys(&table), [64, 67]);
    assert_eq!(table.iter().map(|v| v.starts).sum::<u32>(), 3);
}

#[test]
fn the_quietest_voice_by_level_gives_way() {
    let mut table = table(3, Steal::By(Order::Quietest));
    for key in [72, 48, 60] {
        send(&mut table, note_on(key));
    }
    send(&mut table, note_on(65));
    assert_eq!(keys(&table), [72, 60, 65]);
}

/// Among released voices, whose levels are their keys, the quietest gives way by default, and
/// under [`ReleasedOrder::LongestAgo`] the one released first. A released voice goes before a
/// sounding one either way.
#[test]
fn released_voices_give_way_by_level_or_by_release_order() {
    for (released_order, keys_left) in [
        (ReleasedOrder::Quietest, [72, 60, 65]),
        (ReleasedOrder::LongestAgo, [48, 60, 65]),
    ] {
        let rules =
            VoiceConfig::poly(NonZeroUsize::new(3).unwrap()).with_released_order(released_order);
        let mut table = VoiceTable::new(rules, || Probe {
            key: 0,
            starts: 0,
            released: false,
        });
        for key in [72, 48, 60] {
            send(&mut table, note_on(key));
        }
        // 72, the loudest and the oldest, is released before 48, the quietest.
        send(&mut table, note_off(72));
        send(&mut table, note_off(48));
        send(&mut table, note_on(65));
        let mut sounding = keys(&table);
        sounding.sort_unstable();
        let mut keys_left = keys_left;
        keys_left.sort_unstable();
        assert_eq!(sounding, keys_left, "{released_order:?}");
    }
}

#[test]
fn a_note_off_releases_and_all_sound_off_cuts() {
    let mut table = table(2, Steal::Never);
    send(&mut table, note_on(60));
    send(&mut table, note_on(64));
    send(&mut table, note_off(60));
    assert_eq!(
        table.iter().map(|v| v.released).collect::<Vec<_>>(),
        [true, false]
    );
    send(
        &mut table,
        ChannelVoice::ControlChange {
            controller: ControllerNumber::ALL_SOUND_OFF,
            value: ControlValue::MIN,
        },
    );
    assert!(table.is_empty());
}

#[test]
fn a_command_for_an_ended_voice_is_ignored_and_its_slot_is_free() {
    let mut table = table(1, Steal::Never);
    send(&mut table, note_on(60));
    table.retain(|_, _| false);
    assert!(table.is_empty());
    send(&mut table, note_off(60));
    assert!(table.is_empty());
    send(&mut table, note_on(62));
    assert_eq!(keys(&table), [62]);
}

#[test]
fn retain_keeps_the_voices_it_accepts_in_order() {
    let mut table = table(3, Steal::Never);
    for key in [60, 62, 64] {
        send(&mut table, note_on(key));
    }
    table.retain(|v, _| v.key != 62);
    assert_eq!(keys(&table), [60, 64]);
}

#[test]
fn stepping_allocates_nothing_after_construction() {
    let mut table = table(2, Steal::By(Order::Oldest));
    assert_no_alloc(|| {
        for key in [60, 62, 64, 66] {
            send(&mut table, note_on(key));
        }
        send(&mut table, note_off(64));
        table.retain(|v, _| !v.released);
        table.release_all();
        table.clear();
    });
}

#[test]
fn a_fork_has_no_sounding_voice_and_plays_on_its_own() {
    let mut table = table(2, Steal::Never);
    send(&mut table, note_on(60));
    let mut fork = table.fork(|| Probe {
        key: 0,
        starts: 0,
        released: false,
    });
    assert!(fork.is_empty());
    send(&mut fork, note_on(64));
    assert_eq!(keys(&fork), [64]);
    assert_eq!(keys(&table), [60]);
}

/// The zones and turning the voices off reach the table's voices: a
/// configuration cuts the voice of a channel that enters the zone, and turning
/// them off releases the rest.
#[test]
fn zones_and_turning_voices_off_reach_the_voices() {
    let mut table = table(4, Steal::Never);
    let member = MidiChannel::new(1).unwrap();
    table.receive(member, note_on(60), &One, &());
    send(&mut table, note_on(62));
    let count = MemberCount::new(1).unwrap();
    let zone = Zones::from_zone(Configuration::new(Kind::Upper, count).into());
    table.set_layout(Some(zone), &());
    assert_eq!(keys(&table), [60, 62]);
    let zone = Zones::from_zone(Configuration::new(Kind::Lower, count).into());
    table.set_layout(Some(zone), &());
    assert_eq!(keys(&table), [] as [u8; 0]);

    table.receive(member, note_on(64), &One, &());
    assert!(table.iter().all(|v| !v.released));
    table.turn_voices_off(&());
    assert!(table.iter().all(|v| v.released));
    assert_eq!(keys(&table), [64]);
}

/// The table tells of a voice a new note takes, while it still plays the old note, and of no
/// other.
#[test]
fn a_stolen_voice_is_told_before_it_starts_again() {
    let mut table = table(2, Steal::By(Order::Oldest));
    let mut told = Vec::new();
    let mut send = |table: &mut VoiceTable<Probe>, message| {
        let channel = MidiChannel::new(0).unwrap();
        table.receive_silencing(channel, message, &One, &(), |voice| {
            told.push((voice.key, voice.starts));
        });
    };
    send(&mut table, note_on(60));
    send(&mut table, note_on(64));
    send(&mut table, note_off(64));
    send(&mut table, note_on(67));
    table.retain(|_, _| false);
    send(&mut table, note_on(69));
    // The released voice of 64 gave way to 67; 69 found a free slot.
    assert_eq!(told, [(64, 1)]);
}

/// The table tells of each voice All Sound Off and a GM2 System On cut, while it still plays
/// its note (General MIDI 2 sections 3.5.1 and 4.9.1).
#[test]
fn a_cut_voice_is_told_before_it_is_freed() {
    let channel = MidiChannel::new(0).unwrap();
    let mut table = table(4, Steal::By(Order::Oldest));
    table.receive(channel, note_on(60), &One, &());
    table.receive(channel, note_on(64), &One, &());
    let mut told = Vec::new();
    let off = ChannelVoice::ControlChange {
        controller: ControllerNumber::ALL_SOUND_OFF,
        value: ControlValue::MIN,
    };
    table.receive_silencing(channel, off, &One, &(), |voice| told.push(voice.key));
    assert_eq!(told, [60, 64]);
    assert_eq!(table.len(), 0);

    table.receive(channel, note_on(67), &One, &());
    told.clear();
    let on = Addressed {
        device_id: ALL,
        message: general_midi(gm::Mode::Level2SystemOn),
    };
    table.apply_universal_silencing(on, &(), |voice| told.push(voice.key));
    assert_eq!(told, [67]);
    assert_eq!(table.len(), 0);
}
