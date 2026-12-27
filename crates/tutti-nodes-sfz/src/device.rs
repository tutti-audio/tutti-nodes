//! The MIDI device the node is: `tutti-general-midi`'s MPE receiver in a mode of its own, which
//! keeps what each channel was told, the zones, the tuning and the Master settings, and the
//! notes the node's voices sound.
//!
//! The pedals and modes are the file's, so the receiver keeps them and applies none
//! ([`SfzConfig::MODES`]). The device is no General MIDI one: it reads no GM System message.

use core::num::NonZeroUsize;

use tutti_general_midi::mpe::{Changes, Receiver};
use tutti_general_midi::receiver::Config;
use tutti_midi_receiver::{
    ChannelSettings, Event, NoteControl, NoteEvent, Receiver as ChannelVoices,
};
use tutti_midi_set::Set;
use tutti_midi1::channel_voice::{self, NoteNumber};
use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::receiver::Event as NoteRule;
use tutti_midi1::{MidiChannel, U7};
use tutti_mpe::Zones;
use tutti_sfz::{NoteRecord, Selector, Tuning};
use tutti_ump::Group;
use tutti_ump::midi2::{ChannelVoice, ControlValue, RegisteredPerNoteController};
use tutti_units::Cents;
use tutti_universal_sysex::device_control::master::Master;
use tutti_universal_sysex::tuning::{Capacity, KeyTable};
use tutti_universal_sysex::{Addressed, DeviceId};

use crate::SfzConfig;
use crate::room::Room;

/// The keys of every channel.
const KEYS: usize = 16 * 128;

/// A note the node still has a use for.
#[derive(Debug, Clone, Copy)]
struct Noted {
    id: u32,
    channel: MidiChannel,
    /// Whether its key is down.
    down: bool,
    /// The record selection gave it, and the place of the file whose selector did.
    record: Option<(usize, NoteRecord)>,
    /// When a value of its own last changed.
    moved: u64,
}

/// What may have changed the pitch, pressure or third dimension of a note, by when: each change
/// takes the next count, so that what was read at a count is good while nothing it is made of has a
/// later one.
#[derive(Debug, Clone, Copy, Default)]
struct Moves {
    count: u64,
    /// The last change that may be of any note.
    every: u64,
    /// The last change of each channel.
    channel: [u64; 16],
}

/// What the device says of the note a voice sounds.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Read {
    /// The count of changes it was read at.
    at: u64,
    pub(crate) tuning: Tuning,
    pub(crate) zoned: Option<Zoned>,
}

/// The notes kept, each at the place its id ends in, so that one is found at once.
struct Notes {
    places: Box<[Option<Noted>]>,
    /// The bits of an id that are its place.
    bits: u32,
    /// The number of the last note, the rest of an id: never 0.
    count: u32,
    /// Which places a voice still reads, while room is made.
    read: Box<[bool]>,
}

impl Notes {
    fn new(places: usize) -> Self {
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

    /// The id of the next note, without its place.
    fn next_id(&mut self) -> u32 {
        self.count = if self.count < u32::MAX >> self.bits {
            self.count + 1
        } else {
            1
        };
        self.count << self.bits
    }

    /// How many notes ago the note `id` was struck.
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
    fn room(&mut self, sounding: impl Iterator<Item = u32>) -> Option<(usize, Option<u32>)> {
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
                (!noted.down && !read).then_some((place, noted))
            })
            // The most notes ago.
            .max_by_key(|(_, noted)| self.age(noted.id))?;
        Some((place, Some(noted.id)))
    }
}

/// What an MPE zone says of one of its notes, besides its pitch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Zoned {
    pub(crate) channel: MidiChannel,
    pub(crate) pressure: U7,
    /// The third dimension, `None` where the note's channel reads as it is.
    pub(crate) timbre: Option<ControlValue>,
}

pub(crate) struct Device {
    receiver: Receiver<u32>,
    /// The tuning the node was built with, its program 0 of bank 0.
    built_in: Option<KeyTable>,
    notes: Notes,
    /// The notes the message being read stops at once.
    stopped: Room<u32>,
    moves: Moves,
}

impl Device {
    /// What reads the messages of `group` for `device`, keeping `notes` notes beside those a
    /// selector can keep waiting, with `zones` from the start and `table` as what program 0 of
    /// bank 0 holds. Allocates; nothing else does.
    pub(crate) fn new(
        group: Group,
        device: DeviceId,
        notes: NonZeroUsize,
        zones: Option<Zones>,
        table: Option<KeyTable>,
    ) -> Self {
        // Room for every key of every channel down beside the notes of the voices.
        let config = Config::new(
            notes.saturating_add(KEYS),
            ChannelSettings::DEFAULT.per_note_pitch_bend_sensitivity(),
            Capacity::DEFAULT,
        )
        .with_modes(SfzConfig::MODES)
        .with_device(device);
        let receiver = Receiver::new(group, config).with_initialized_layout(zones);
        let places = notes.saturating_add(Selector::WAITING).get();
        let mut device = Self {
            receiver,
            built_in: table,
            notes: Notes::new(places),
            stopped: Room::new(places),
            moves: Moves::default(),
        };
        device.store_built_in();
        device
    }

    /// Puts the tuning the node was built with, if any, in program 0 of bank 0, which every
    /// channel then plays: what a System Reset returns to.
    fn store_built_in(&mut self) {
        if let Some(table) = self.built_in {
            // Every capacity has program 0 of bank 0.
            let stored = self.receiver.set_table(U7::MIN, U7::MIN, table);
            debug_assert!(stored.is_ok(), "no tuning program 0 of bank 0");
            let _ = self.heard();
        }
    }

    /// What each channel was told, the zones' Manager Channels, and each note's pitch.
    pub(crate) fn channels(&self) -> &ChannelVoices<u32> {
        self.receiver
            .general_midi()
            .universal_receiver()
            .channel_voice_receiver()
    }

    /// The Manager Channel of the zone `channel` is in.
    pub(crate) fn manager(&self, channel: MidiChannel) -> Option<MidiChannel> {
        self.channels().manager(channel)
    }

    /// The channels a Control Change of `channel` is of: itself, and from a Manager Channel
    /// every channel of its zone.
    pub(crate) fn zone_of(&self, channel: MidiChannel) -> Set<MidiChannel> {
        let zone = self.channels().managed_by(channel);
        if zone.is_empty() {
            return Set::from([channel]);
        }
        zone
    }

    /// A MIDI 1.0 message as its MIDI 2.0 one, `None` for part of a sequence that is not
    /// complete.
    pub(crate) fn translate(
        &mut self,
        channel: MidiChannel,
        message: channel_voice::Message,
    ) -> Option<ChannelVoice> {
        let read = self.receiver.translate(channel, message);
        // A part of a sequence changes its channel too, and no receive follows to take that:
        // left in the receiver, it would be read as the next message's, of whatever channel.
        if read.is_none() {
            let _ = self.heard();
        }
        read
    }

    /// Reads a message of `channel` that is no Note On. The changes name the channels it was
    /// read on, none where a zone ignores it.
    pub(crate) fn receive(&mut self, channel: MidiChannel, message: ChannelVoice) -> Changes {
        // Id 0 names no note, and only a Note On starts one.
        let _ = self.receiver.receive(channel, message, 0, |_| None);
        self.heard()
    }

    /// Starts a note, and returns its id. It is kept past its voices and its key, for the
    /// release region a pedal delays. Where there is no room for another, the oldest whose key
    /// is up and that no voice of `sounding` sounds is ended; with none, the note is not kept.
    pub(crate) fn note_on(
        &mut self,
        channel: MidiChannel,
        message: ChannelVoice,
        sounding: impl Iterator<Item = u32>,
    ) -> Option<u32> {
        let mut id = self.notes.next_id();
        let place = self.notes.room(sounding);
        if let Some((place, ended)) = place {
            if let Some(ended) = ended {
                self.receiver.end(ended);
            }
            // `place` is under `1 << bits`.
            id |= place as u32;
            self.notes.places[place] = Some(Noted {
                id,
                channel,
                down: true,
                record: None,
                moved: 0,
            });
        }
        let started = self.receiver.receive(channel, message, id, |_| None);
        let _ = self.heard();
        let (place, _) = place?;
        if started.is_none() {
            self.notes.places[place] = None;
            return None;
        }
        Some(id)
    }

    /// Reads a Universal System Exclusive message. A reply (a Bulk Tuning Dump) is dropped:
    /// the node has no event output to send it on.
    pub(crate) fn receive_universal(&mut self, heard: Addressed) {
        let _ = self.receiver.receive_universal(heard);
        let _ = self.heard();
    }

    /// Releases every note, as for an input that went quiet. Returns the damper and the
    /// sostenuto, each with the channels it came up on.
    pub(crate) fn turn_voices_off(&mut self) -> [(ControllerNumber, Set<MidiChannel>); 2] {
        let pedals = [ControllerNumber::DAMPER_PEDAL, ControllerNumber::SOSTENUTO];
        let down = pedals.map(|pedal| (pedal, self.down(pedal)));
        self.receiver.turn_voices_off();
        let _ = self.heard();
        down.map(|(pedal, down)| (pedal, down.difference(self.down(pedal))))
    }

    /// The channels whose settings read `pedal` on.
    fn down(&self, pedal: ControllerNumber) -> Set<MidiChannel> {
        let channels = self.channels();
        MidiChannel::all()
            .filter(|&each| channels.channel(each).controller(pedal).to_u7().is_on())
            .collect()
    }

    /// The power-up state: the stored tuning programs are kept, but program 0 of bank 0 holds
    /// the tuning built in again.
    pub(crate) fn system_reset(&mut self) {
        self.receiver.system_reset();
        let _ = self.heard();
        self.store_built_in();
        self.stopped.clear();
        self.notes.places.fill(None);
    }

    fn next_count(&mut self) -> u64 {
        self.moves.count += 1;
        self.moves.count
    }

    fn every_note_moved(&mut self) {
        self.moves.every = self.next_count();
    }

    fn note_moved(&mut self, id: u32) {
        let count = self.next_count();
        if let Some(noted) = self.notes.get_mut(id) {
            noted.moved = count;
        }
    }

    /// The notes of `channel`, and from a Manager Channel those of its zone.
    fn channel_moved(&mut self, channel: MidiChannel) {
        let count = self.next_count();
        for each in self.zone_of(channel) {
            self.moves.channel[usize::from(each.get())] = count;
        }
    }

    /// Takes what the receiver reports of the call just made to it: keeps what its events say
    /// of the notes' keys, marks the notes they and its changes say may have moved, and
    /// returns the changes. Every call that has the receiver read something ends here.
    fn heard(&mut self) -> Changes {
        while let Some(event) = self.receiver.next_event() {
            match event {
                Event::Note(note) => match note {
                    NoteRule::Start(note) => self.note_moved(note.id),
                    NoteRule::Retarget { from, to } | NoteRule::Retrigger { from, to } => {
                        self.note_moved(from);
                        self.note_moved(to.id);
                    }
                    NoteRule::Release { id, .. } => {
                        self.note_moved(id);
                        self.note_up(id, false);
                    }
                    NoteRule::Stop(id) => {
                        self.note_moved(id);
                        self.note_up(id, true);
                    }
                    NoteRule::Recapture(id) => self.note_moved(id),
                },
                Event::PerNote(note) => match note {
                    NoteEvent::Started { id, .. }
                    | NoteEvent::Control { id, .. }
                    | NoteEvent::Cleared { id, .. }
                    | NoteEvent::Released { id, .. } => self.note_moved(id),
                    // A note the receiver drops, as one struck over four times on its key is,
                    // has voices the selector's own Note Off still finds.
                    NoteEvent::Dropped { id, .. } => {
                        self.note_moved(id);
                        self.note_up(id, false);
                    }
                },
                Event::ChannelPitch { channel, .. } => self.channel_moved(channel),
                Event::Retune { id, .. } => self.note_moved(id),
                Event::SoundOff { .. } => {}
            }
        }
        let changes = self.receiver.take_changes();
        let universal = &changes.general_midi.universal;
        if universal.tuning
            || changes.zones
            || !changes.reset.is_empty()
            || changes.general_midi.status
        {
            self.every_note_moved();
        } else if !universal.base.items.is_empty() {
            for channel in universal.base.channels {
                self.channel_moved(channel);
            }
        }
        changes
    }

    /// The key of `id` is up; with `stop`, its voices are to be stopped at once.
    fn note_up(&mut self, id: u32, stop: bool) {
        if let Some(noted) = self.notes.get_mut(id) {
            noted.down = false;
            if stop {
                // There is room: one a note kept.
                let _ = self.stopped.push(id);
            }
        }
    }

    /// The next of the notes to stop at once.
    pub(crate) fn pop_stopped(&mut self) -> Option<u32> {
        self.stopped.pop()
    }

    /// Brings `read`, what was last read for a voice of `note` struck at `key` of `channel`, up
    /// to now: it is read again only where a message since may have changed it.
    pub(crate) fn read_again(
        &self,
        read: &mut Option<Read>,
        channel: MidiChannel,
        key: NoteNumber,
        note: Option<u32>,
    ) -> Read {
        let noted = note.and_then(|id| self.notes.get(id));
        let of_channel = |channel: MidiChannel| self.moves.channel[usize::from(channel.get())];
        let moved = noted
            .map_or(0, |noted| noted.moved.max(of_channel(noted.channel)))
            .max(of_channel(channel))
            .max(self.moves.every);
        match *read {
            Some(read) if read.at >= moved => read,
            _ => *read.insert(Read {
                at: self.moves.count,
                tuning: self.tuning(channel, key, note),
                zoned: note.and_then(|id| self.zoned(id)),
            }),
        }
    }

    /// The pressure and third dimension of `note`, while it is a zone's.
    pub(crate) fn zoned(&self, note: u32) -> Option<Zoned> {
        let channel = self.notes.get(note)?.channel;
        let manager = self.manager(channel)?;
        let channels = self.channels();
        let pressure = channels.note_pressure(note)?.to_u7();
        let timbre = channels
            .note_values(note)
            .find_map(|control| match control {
                NoteControl::Registered(RegisteredPerNoteController::SoundController5, value) => {
                    Some(value)
                }
                _ => None,
            });
        // At the centre with nothing sent, the file's own value of Control Change 74 stands.
        let told = [channel, manager].into_iter().any(|each| {
            let settings = channels.channel(each);
            settings
                .last_received(ControllerNumber::SOUND_CONTROLLER_5)
                .is_some()
        });
        Some(Zoned {
            channel,
            pressure,
            timbre: timbre.filter(|&value| told || value != ControlValue::CENTER),
        })
    }

    /// Keeps the record the selector of the file at `place` gave the note `id`.
    pub(crate) fn record(&mut self, id: u32, place: usize, record: NoteRecord) {
        if let Some(noted) = self.notes.get_mut(id) {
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
    ///
    /// The pitch wheel of a channel in no zone is not in it: a voice reads that by the file's
    /// range. In a zone both channels' bends are the note's own.
    pub(crate) fn tuning(
        &self,
        channel: MidiChannel,
        key: NoteNumber,
        note: Option<u32>,
    ) -> Tuning {
        let (retune, bend) = match note.and_then(|id| self.channels().note_pitch(id)) {
            Some(pitch) => (
                pitch.key.get() - f64::from(key.get()),
                pitch.per_note_bend + pitch.channel_tuning,
            ),
            // A voice no note is kept for, such as one a controller started: its key's
            // tuning, and no note's own pitch.
            None => (
                self.receiver
                    .general_midi()
                    .universal_receiver()
                    .key_tuning(channel, key)
                    .get(),
                self.channels().pitch_of_key(channel, key).channel_tuning,
            ),
        };
        Tuning {
            key: Cents::new(100.0 * retune),
            bend: Cents::new(100.0 * bend.get()),
        }
    }

    /// The Master Volume, Balance and Tuning the Universal messages set.
    pub(crate) fn master(&self) -> &Master {
        self.receiver.general_midi().universal_receiver().master()
    }
}

#[cfg(test)]
mod tests;
