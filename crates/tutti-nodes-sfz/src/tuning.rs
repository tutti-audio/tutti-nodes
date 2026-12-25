//! What the device adds to the pitch of each note: MIDI Tuning, Channel and Master Tuning, a
//! Per-Note Pitch Bend and a MIDI 2.0 note's own pitch. The pitch wheel is not among them: a
//! voice reads it by the file's range.
//!
//! The messages are read by `tutti-universal-sysex`'s receiver, which is the one the other
//! instruments' allocator reads them with.

use core::num::NonZeroUsize;

use tutti_midi1::channel_voice::{self, NoteNumber};
use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::{MidiChannel, U7};
use tutti_sfz::Tuning;
use tutti_ump::Group;
use tutti_ump::controller_state::InitialValues;
use tutti_ump::midi2::ChannelVoice;
use tutti_ump::per_note::{NoteControl, NoteEvent};
use tutti_ump::receiver as channel_voices;
use tutti_units::{Cents, Semitones};
use tutti_universal_sysex::receiver::{Config, Event, Receiver};
use tutti_universal_sysex::tuning::Capacity;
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
}

pub(crate) struct Tuner {
    receiver: Receiver<u32>,
    notes: Notes,
    /// The notes the message being read moves.
    moved: Room<u32>,
    /// The note last struck at each key of each channel, 0 for none.
    latest: Box<[[u32; 128]; 16]>,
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
        let numbers = u32::MAX >> self.bits;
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
            .max_by_key(|(_, noted)| self.count.wrapping_sub(noted.id >> self.bits) & numbers)?;
        Some((place, Some(noted.id)))
    }
}

impl Tuner {
    /// What reads the messages of `group` for `device`, keeping `notes` notes. Allocates;
    /// nothing else does.
    pub(crate) fn new(group: Group, device: DeviceId, notes: NonZeroUsize) -> Self {
        // Room for every key of every channel down beside the notes of the voices.
        let keys = notes.saturating_add(KEYS);
        let channel_voice = channel_voices::Config::new(
            tutti_midi1::receiver::Config::new(keys),
            INITIAL_VALUES,
            PER_NOTE_BEND_RANGE,
        );
        Self {
            receiver: Receiver::new(
                group,
                Config::new(channel_voice, Capacity::DEFAULT).with_device(device),
            ),
            notes: Notes::new(notes.get()),
            moved: Room::new(notes.get()),
            latest: Box::new([[0; 128]; 16]),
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
                });
            }
            self.latest[channel.index()][usize::from(key.get())] = latest;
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

    /// What the device adds to the pitch of a voice of `note`, struck at `key` of `channel`.
    pub(crate) fn of(&self, channel: MidiChannel, key: NoteNumber, note: Option<u32>) -> Tuning {
        let noted = note.and_then(|id| self.notes.get(id));
        let (retune, bend) = match noted {
            Some(noted) => (noted.retune, noted.bend),
            // A voice no note is kept for, such as one a controller started.
            None => (self.receiver.key_tuning(channel, key), Semitones::new(0.0)),
        };
        let channels = self.receiver.channel_voice_receiver();
        let device = channels.channel(channel).channel_tuning()
            + channels.master_tuning(channel)
            + channels.pitch_control(channel);
        Tuning {
            key: Cents::new(100.0 * retune.get()),
            bend: Cents::new(100.0 * (bend + device).get()),
        }
    }

    pub(crate) fn reset(&mut self) {
        self.receiver.reset();
        self.notes.places.fill(None);
        *self.latest = [[0; 128]; 16];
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
