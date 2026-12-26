//! What the device says of each note: the pitch it adds (MIDI Tuning, Channel and Master
//! Tuning, a Per-Note Pitch Bend and a MIDI 2.0 note's own pitch), and in an MPE zone the
//! note's bend, pressure and third dimension. Outside a zone the pitch wheel is not among
//! them: a voice reads it by the file's range.
//!
//! The messages are read by `tutti-universal-sysex`'s receiver and by `tutti-mpe`'s, which
//! are the ones the other instruments' allocator reads them with.

use core::num::NonZeroUsize;

use tutti_general_midi::master;
use tutti_midi1::channel_voice::{self, NoteNumber};
use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::{MidiChannel, U7};
use tutti_mpe::receiver::{Event as ZoneEvent, Scope};
use tutti_mpe::{Layout as _, Zones};
use tutti_sfz::{NoteRecord, Tuning};
use tutti_ump::Group;
use tutti_ump::controller_state::InitialValues;
use tutti_ump::midi2::{Attribute, ChannelVoice, ControlValue};
use tutti_ump::per_note::{NoteControl, NoteEvent};
use tutti_ump::receiver as channel_voices;
use tutti_units::{Cents, Semitones};
use tutti_universal_sysex::device_control::master::Master;
use tutti_universal_sysex::receiver::{Config, Event, Receiver};
use tutti_universal_sysex::tuning::{Capacity, KeyTable};
use tutti_universal_sysex::{Addressed, DeviceId};

use crate::room::Room;

/// How many notes the tuning keeps beyond one a voice: those whose voices are over, which a
/// release region a pedal delays still sounds. `tutti-sfz` keeps as many keys waiting.
const KEPT: usize = 256;

/// A full Per-Note Pitch Bend until RPN 00/07 says otherwise: the instruments' allocator's.
const PER_NOTE_BEND_RANGE: Semitones = Semitones::new(48.0);

/// What a channel of the receiver starts with. None of it is read: a voice has its
/// controllers and the wheel's range from the file.
const INITIAL_VALUES: InitialValues = InitialValues {
    volume: U7::new(100).unwrap(),
    pan: U7::new(64).unwrap(),
    expression: U7::new(127).unwrap(),
    reverb_send: U7::new(40).unwrap(),
    chorus_send: U7::MIN,
    bend_range: Semitones::new(2.0),
    modulation_range: Cents::new(50.0),
};

/// The keys of every channel.
const KEYS: usize = 16 * 128;

/// A note a voice may sound.
#[derive(Debug, Clone, Copy)]
struct Noted {
    id: u32,
    channel: MidiChannel,
    key: NoteNumber,
    /// How far the pitch of its key is from that key: MIDI Tuning, or the note's own pitch.
    retune: Semitones,
    /// Its Per-Note Pitch Bend.
    bend: Semitones,
    /// What its zone says of it, where it is a zone's note.
    zone: Option<Zoned>,
    /// The record selection gave it, and the place of the file whose selector did.
    record: Option<(usize, NoteRecord)>,
}

/// What an MPE zone says of one of its notes, kept here so that a voice reads it at once.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Zoned {
    /// Its two channels' Pitch Bends.
    bend: Semitones,
    pub(crate) pressure: ControlValue,
    /// The third dimension.
    pub(crate) timbre: ControlValue,
}

pub(crate) struct Tuner {
    receiver: Receiver<u32>,
    notes: Notes,
    /// The notes the message being read moves.
    moved: Room<u32>,
    /// The note last struck at each key of each channel, 0 for none.
    latest: Box<[[u32; 128]; 16]>,
    /// The zones, and the notes in them.
    zones: tutti_mpe::receiver::Receiver<u32, Zones>,
    /// The zones the node was built with.
    configured: Option<Zones>,
    /// The tuning the node was built with, its program 0 of bank 0.
    built_in: Option<KeyTable>,
    /// The notes the message being read stops at once.
    stopped: Room<u32>,
}

/// The notes kept, each at the place its id ends in, so that one is found at once.
struct Notes {
    places: Box<[Option<Noted>]>,
    /// The bits of an id that are its place.
    bits: u32,
    /// The number of the last message, the rest of an id: never 0.
    count: u32,
    /// Which places a voice or a key still reads, while room is made.
    read: Box<[bool]>,
}

impl Notes {
    fn new(notes: usize) -> Self {
        let places = notes.saturating_add(KEPT);
        Self {
            places: vec![None; places].into_boxed_slice(),
            // Far past the voices a node can be asked for.
            bits: places.next_power_of_two().trailing_zeros().min(31),
            count: 0,
            read: vec![false; places].into_boxed_slice(),
        }
    }

    fn place_of(&self, id: u32) -> usize {
        (id & ((1 << self.bits) - 1)) as usize
    }

    /// The id of the next message, which names no note until one is put at it.
    fn next_id(&mut self) -> u32 {
        self.count = if self.count < u32::MAX >> self.bits {
            self.count + 1
        } else {
            1
        };
        self.count << self.bits
    }

    /// How many messages ago the note `id` was struck.
    fn age(&self, id: u32) -> u32 {
        self.count.wrapping_sub(id >> self.bits) & (u32::MAX >> self.bits)
    }

    fn get(&self, id: u32) -> Option<&Noted> {
        let noted = self.places.get(self.place_of(id))?;
        noted.as_ref().filter(|noted| noted.id == id)
    }

    fn get_mut(&mut self, id: u32) -> Option<&mut Noted> {
        let place = self.place_of(id);
        let noted = self.places.get_mut(place)?;
        noted.as_mut().filter(|noted| noted.id == id)
    }

    /// A place for a new note: a free one, else that of the oldest note whose key is up and
    /// that no voice of `sounding` sounds. Returns the note that was there.
    fn room(
        &mut self,
        down: &[u128; 16],
        sounding: impl Iterator<Item = u32>,
    ) -> Option<(usize, Option<u32>)> {
        if let Some(free) = self.places.iter().position(Option::is_none) {
            return Some((free, None));
        }
        self.read.fill(false);
        for id in sounding {
            if self.get(id).is_some() {
                let place = self.place_of(id);
                self.read[place] = true;
            }
        }
        let (place, noted) = self
            .places
            .iter()
            .zip(&self.read)
            .enumerate()
            .filter_map(|(place, (noted, &read))| {
                let noted = (*noted)?;
                let up = down[noted.channel.index()] & (1 << noted.key.get()) == 0;
                (up && !read).then_some((place, noted))
            })
            // The most messages ago.
            .max_by_key(|(_, noted)| self.age(noted.id))?;
        Some((place, Some(noted.id)))
    }
}

impl Tuner {
    /// What reads the messages of `group` for `device`, keeping `notes` notes. Allocates;
    /// nothing else does.
    pub(crate) fn new(
        group: Group,
        device: DeviceId,
        notes: NonZeroUsize,
        configured: Option<Zones>,
    ) -> Self {
        // Room for every key of every channel down beside the notes of the voices.
        let keys = notes.saturating_add(KEYS);
        let channel_voice = channel_voices::Config::new(
            tutti_midi1::receiver::Config::new(keys),
            INITIAL_VALUES,
            PER_NOTE_BEND_RANGE,
        );
        let notes_kept = Notes::new(notes.get());
        // As many as are kept here, which ends one before the zones would have to.
        let places = notes.saturating_add(KEPT);
        let mut zones = tutti_mpe::receiver::Receiver::new(group, places);
        zones.set_layout(configured);
        Self {
            zones,
            configured,
            built_in: None,
            stopped: Room::new(places.get()),
            receiver: Receiver::new(
                group,
                Config::new(channel_voice, Capacity::DEFAULT).with_device(device),
            ),
            notes: notes_kept,
            moved: Room::new(notes.get()),
            latest: Box::new([[0; 128]; 16]),
        }
    }

    /// The tuner built with `table`, stored, as what program 0 of bank 0 holds at first.
    pub(crate) fn with_built_in(mut self, table: Option<KeyTable>) -> Self {
        self.built_in = table;
        self.store_built_in();
        self
    }

    /// Puts the tuning the node was built with, if any, in program 0 of bank 0, which every
    /// channel then plays: what a System Reset returns to.
    pub(crate) fn store_built_in(&mut self) {
        if let Some(table) = self.built_in {
            // Every capacity has program 0 of bank 0.
            let stored = self.receiver.set_table(U7::MIN, U7::MIN, table);
            debug_assert!(stored.is_ok(), "no tuning program 0 of bank 0");
        }
    }

    /// A MIDI 1.0 message as the MIDI 2.0 one the tuning reads: a Registered Parameter
    /// comes whole.
    pub(crate) fn translate(
        &mut self,
        channel: MidiChannel,
        message: channel_voice::Message,
    ) -> Option<ChannelVoice> {
        self.receiver.translate(channel, message)
    }

    /// A MIDI 1.0 message as the MIDI 2.0 one the zones read: the MPE Configuration Message
    /// and a Pitch Bend Sensitivity come whole.
    pub(crate) fn zone_translate(
        &mut self,
        channel: MidiChannel,
        message: channel_voice::Message,
    ) -> Option<ChannelVoice> {
        self.zones.translate(channel, message)
    }

    /// Has the zones read a message of `channel` that is no Note On or Note Off. Returns the
    /// notes it reaches, `None` where a zone ignores it.
    pub(crate) fn hear_zone(
        &mut self,
        channel: MidiChannel,
        message: ChannelVoice,
    ) -> Option<Scope> {
        let received = self.zones.receive(channel, message);
        let scope = received.scope;
        collect_zone(&mut self.stopped, &mut self.moved, received.events);
        if self.moved.is_full() {
            for place in 0..self.notes.places.len() {
                if let Some(noted) = self.notes.places[place] {
                    self.read_zone(noted.id);
                }
            }
        } else {
            for at in 0..self.moved.len() {
                self.read_zone(self.moved[at]);
            }
        }
        self.moved.clear();
        scope
    }

    /// Reads again what its zone says of the note `id`.
    fn read_zone(&mut self, id: u32) {
        let zones = &self.zones;
        let zone = zones.pitch_bend(id).zip(zones.expression(id));
        if let Some(noted) = self.notes.get_mut(id) {
            noted.zone = zone.map(|(bend, expression)| Zoned {
                bend,
                pressure: expression.pressure,
                timbre: expression.timbre,
            });
        }
    }

    pub(crate) fn zones(&self) -> Option<Zones> {
        self.zones.layout().copied()
    }

    /// The Manager Channel of the zone `channel` is in.
    pub(crate) fn manager_of(&self, channel: MidiChannel) -> Option<MidiChannel> {
        manager_in(self.zones.layout(), channel)
    }

    /// The next of the notes to stop at once.
    pub(crate) fn pop_stopped(&mut self) -> Option<u32> {
        self.stopped.pop()
    }

    /// The pressure and third dimension of `note`, while it is a zone's.
    pub(crate) fn expression(&self, note: u32) -> Option<Zoned> {
        self.notes.get(note)?.zone
    }

    /// Releases every note of every zone.
    pub(crate) fn turn_voices_off(&mut self) {
        self.zones.turn_voices_off();
    }

    /// Gives `to` what `from` has been told of its tuning, as a channel that joins a zone.
    pub(crate) fn copy_channel(&mut self, from: MidiChannel, to: MidiChannel) {
        let events = self.receiver.copy_channel(from, to);
        collect(&mut self.moved, events);
        self.read_moved();
    }

    /// Reads a message of `channel`. A note is kept past its voices and its key, for the
    /// release region a pedal delays. Where there is no room for another, the oldest whose key
    /// is up in `down` and that no voice of `sounding` sounds is ended.
    pub(crate) fn hear(
        &mut self,
        channel: MidiChannel,
        message: ChannelVoice,
        down: &[u128; 16],
        sounding: impl Iterator<Item = u32>,
    ) {
        let struck = match message {
            ChannelVoice::NoteOn { note, .. } => Some(note),
            // Mono and Omni are not an SFZ instrument's.
            ChannelVoice::ControlChange { controller, .. }
                if controller.get() >= ControllerNumber::OMNI_MODE_OFF.get() =>
            {
                return;
            }
            _ => None,
        };
        let mut id = self.notes.next_id();
        if let Some(key) = struck {
            // With no room the key has no note: a voice of it takes the key's tuning.
            let mut latest = 0;
            if let Some((place, ended)) = self.notes.room(down, sounding) {
                if let Some(ended) = ended {
                    self.receiver.end(ended);
                    self.zones.end(ended);
                }
                // `place` is under `1 << bits`.
                id |= place as u32;
                latest = id;
                self.notes.places[place] = Some(Noted {
                    id,
                    channel,
                    key,
                    retune: Semitones::new(0.0),
                    bend: Semitones::new(0.0),
                    zone: None,
                    record: None,
                });
                let started = self
                    .zones
                    .start(channel, key, Attribute::NoAttributeData, id);
                collect_zone(&mut self.stopped, &mut self.moved, started.events);
                self.read_zone(id);
            }
            self.latest[channel.index()][usize::from(key.get())] = latest;
        }
        if let ChannelVoice::NoteOff { note, .. } = message {
            self.zones.note_off(channel, note);
        }
        let received = self.receiver.receive(channel, message, id, |_| None);
        collect(&mut self.moved, received.events);
        if struck.is_some() {
            // There is room, or the note is not kept and the id names none.
            let _ = self.moved.push(id);
        }
        self.read_moved();
    }

    /// Reads a Universal System Exclusive message.
    pub(crate) fn hear_universal(&mut self, heard: Addressed) {
        let response = self.receiver.receive_universal(heard);
        collect(&mut self.moved, response.events);
        self.read_moved();
    }

    /// Reads again the pitch of each note the message moved, of all of them where it moved
    /// more than are listed.
    fn read_moved(&mut self) {
        let channels = self.receiver.channel_voice_receiver();
        let all = self.moved.is_full();
        let read = |noted: &mut Noted| {
            // A note its number no longer keeps stays as it was last read.
            if let Some(pitch) = channels.key_pitch(noted.id) {
                noted.retune = Semitones::new(pitch.get() - f64::from(noted.key.get()));
            }
            if let Some(bend) = channels.per_note_bend(noted.id) {
                noted.bend = bend;
            }
        };
        if all {
            self.notes.places.iter_mut().flatten().for_each(read);
        } else {
            for &id in self.moved.iter() {
                if let Some(noted) = self.notes.get_mut(id) {
                    read(noted);
                }
            }
        }
        self.moved.clear();
    }

    /// The note last struck at `key` of `channel`, while it is kept.
    pub(crate) fn note(&self, channel: MidiChannel, key: NoteNumber) -> Option<u32> {
        let id = self.latest[channel.index()][usize::from(key.get())];
        (id != 0).then_some(id)
    }

    /// Keeps the record the selector of the file at `place` gave the note last struck at `key`
    /// of `channel`.
    pub(crate) fn record(
        &mut self,
        channel: MidiChannel,
        key: NoteNumber,
        place: usize,
        record: NoteRecord,
    ) {
        if let Some(id) = self.note(channel, key)
            && let Some(noted) = self.notes.get_mut(id)
        {
            noted.record = Some((place, record));
        }
    }

    /// The note of `record` of the file at `place`, while it is kept: the newest of them, where
    /// a key was struck again while down and kept its record.
    pub(crate) fn recorded(&self, place: usize, record: NoteRecord) -> Option<u32> {
        let notes = self.notes.places.iter().flatten();
        notes
            .filter(|noted| noted.record == Some((place, record)))
            .min_by_key(|noted| self.notes.age(noted.id))
            .map(|noted| noted.id)
    }

    /// Forgets the records of the file that was at `place`, whose numbers another's start anew.
    pub(crate) fn forget_records(&mut self, place: usize) {
        for noted in self.notes.places.iter_mut().flatten() {
            if noted.record.is_some_and(|(of, _)| of == place) {
                noted.record = None;
            }
        }
    }

    /// What the device adds to the pitch of a voice of `note`, struck at `key` of `channel`.
    pub(crate) fn of(&self, channel: MidiChannel, key: NoteNumber, note: Option<u32>) -> Tuning {
        let noted = note.and_then(|id| self.notes.get(id));
        let (retune, bend) = match noted {
            Some(noted) => (noted.retune, noted.bend),
            // A voice no note is kept for, such as one a controller started.
            None => (self.receiver.key_tuning(channel, key), Semitones::new(0.0)),
        };
        let channels = self.receiver.channel_voice_receiver();
        // A zone's note bends by its two channels: no Per-Note message reaches it.
        let bend = noted
            .and_then(|noted| noted.zone)
            .map_or(bend, |zone| zone.bend);
        let device = channels.channel(channel).channel_tuning()
            + channels.master_tuning(channel)
            + channels.pitch_control(channel);
        Tuning {
            key: Cents::new(100.0 * retune.get()),
            bend: Cents::new(100.0 * (bend + device).get()),
        }
    }

    /// The Master Volume, Balance and Tuning the Universal messages set.
    pub(crate) fn master(&self) -> &Master {
        self.receiver.master()
    }

    pub(crate) fn reset(&mut self) {
        // The device's own Master levels are its knob's, not a status (M1 p.57): the
        // receiver's reset clears them with the others.
        let mut master = *self.receiver.master();
        master::reset_to_initial_status(&mut master);
        self.receiver.reset();
        // Both have no Master Tuning, so no pitch moves.
        let _ = self.receiver.set_master(master);
        self.zones.system_reset();
        self.zones.set_layout(self.configured);
        self.stopped.clear();
        self.notes.places.fill(None);
        *self.latest = [[0; 128]; 16];
    }
}

/// The Manager Channel of the zone of `zones` that `channel` is in.
pub(crate) fn manager_in(zones: Option<&Zones>, channel: MidiChannel) -> Option<MidiChannel> {
    zones?.manager_of(channel)
}

/// Lists the notes `events` say to stop at once, and those they say have changed. A full list
/// of the changed reads every note.
fn collect_zone(stopped: &mut Room<u32>, moved: &mut Room<u32>, events: &[ZoneEvent<u32>]) {
    for &event in events {
        let id = match event {
            ZoneEvent::Stop(id) => {
                // There is room: one a note kept.
                let _ = stopped.push(id);
                id
            }
            ZoneEvent::Note(NoteEvent::Control { id, .. }) => id,
            _ => continue,
        };
        let _ = moved.push(id);
    }
}

/// Lists the notes `events` say a message moved, as far as there is room.
fn collect(moved: &mut Room<u32>, events: &[Event<u32>]) {
    for &event in events {
        let id = match event {
            Event::Retune { id, .. } => id,
            Event::ChannelVoice(channel_voices::Event::PerNote(
                NoteEvent::Control {
                    id,
                    control: NoteControl::Pitch(_),
                    ..
                }
                | NoteEvent::Reset { id },
            )) => id,
            _ => continue,
        };
        // A full list reads every note.
        let _ = moved.push(id);
    }
}
