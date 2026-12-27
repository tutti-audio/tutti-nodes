//! The keys an arpeggiator or a note repeat is given: down, kept by a pedal, or latched.

use alloc::vec::Vec;
use core::num::NonZeroUsize;

use tutti_midi1::channel_voice::NoteNumber;
use tutti_midi1::control_change::{ControllerNumber, Stop};
use tutti_midi1::receiver::{Config, Event, Receiver};
use tutti_midi1::{MidiChannel, U7};
use tutti_ump::midi2;

/// What a key's Note On says beside its number, in the protocol it came in.
#[derive(Clone, Copy, Debug)]
pub(crate) enum NoteOn {
    Midi1(U7),
    Midi2(midi2::Velocity, midi2::Attribute),
}

/// One strike of a key.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Strike {
    /// The number of the strike: a later one is greater.
    pub(crate) id: u64,
    pub(crate) channel: MidiChannel,
    pub(crate) key: NoteNumber,
    pub(crate) on: NoteOn,
}

impl Strike {
    /// The strike `semitones` up. A note with an Attribute Pitch 7.9 sounds at that pitch and not
    /// at its number's (M2-104 section 7.4.15), so both move; `None` if either leaves its range.
    pub(crate) fn raised(mut self, semitones: u8) -> Option<Self> {
        self.key = NoteNumber::new(self.key.get().checked_add(semitones)?)?;
        if let NoteOn::Midi2(_, midi2::Attribute::Pitch7_9(pitch)) = &mut self.on {
            *pitch = pitch.transposed(i8::try_from(semitones).ok()?)?;
        }
        Some(self)
    }
}

/// The keys of one Group. Which keys the pedals keep is [`Receiver`]'s rule; the latch is added
/// on top of it.
#[derive(Debug)]
pub(crate) struct Keys {
    receiver: Receiver<u64, ()>,
    /// The receiver's events of one message, as it cannot be told while they are borrowed.
    events: Vec<Event<u64, ()>>,
    /// The keys down or kept by a pedal. Never longer than `capacity`.
    down: Vec<Strike>,
    /// The latched chord. Never longer than `capacity`.
    latched: Vec<Strike>,
    latching: bool,
    capacity: usize,
    strikes: u64,
    evicted: u64,
}

impl Keys {
    pub(crate) fn new(capacity: usize) -> Self {
        let notes = NonZeroUsize::new(capacity).unwrap_or(NonZeroUsize::MIN);
        let config = Config::new(notes);
        Self {
            receiver: Receiver::new(config),
            events: Vec::with_capacity(config.max_events()),
            down: Vec::with_capacity(notes.get()),
            latched: Vec::with_capacity(notes.get()),
            latching: false,
            capacity: notes.get(),
            strikes: 0,
            evicted: 0,
        }
    }

    /// The keys the effect plays: the latched chord, or those down and kept.
    pub(crate) fn active(&self) -> &[Strike] {
        if self.latching {
            &self.latched
        } else {
            &self.down
        }
    }

    /// The strikes dropped to make room for newer ones.
    pub(crate) fn evicted(&self) -> u64 {
        self.evicted
    }

    pub(crate) fn set_latch(&mut self, on: bool) {
        if on == self.latching {
            return;
        }
        self.latching = on;
        self.latched.clear();
        if on {
            self.latched.extend_from_slice(&self.down);
        }
    }

    /// A Note On. Whether it starts a new latched chord.
    pub(crate) fn note_on(&mut self, channel: MidiChannel, key: NoteNumber, on: NoteOn) -> bool {
        let fresh = self.latching && self.down.is_empty();
        self.strikes += 1;
        let note = Strike {
            id: self.strikes,
            channel,
            key,
            on,
        };
        let events = self.receiver.note_on(channel, key, (), note.id).events;
        self.events.clear();
        self.events.extend_from_slice(events);
        self.take_events();
        if self.down.len() < self.capacity {
            self.down.push(note);
        }
        if self.latching {
            if fresh {
                self.latched.clear();
            }
            let same = |note: &&mut Strike| note.channel == channel && note.key == key;
            if let Some(note) = self.latched.iter_mut().find(same) {
                note.on = on;
            } else {
                if self.latched.len() >= self.capacity {
                    self.latched.remove(0);
                    self.evicted = self.evicted.saturating_add(1);
                }
                self.latched.push(note);
            }
        }
        fresh
    }

    pub(crate) fn note_off(&mut self, channel: MidiChannel, key: NoteNumber) {
        let events = self.receiver.note_off(channel, key, (), |_| None).events;
        self.events.clear();
        self.events.extend_from_slice(events);
        self.take_events();
    }

    /// A pedal, Reset All Controllers or All Notes Off.
    pub(crate) fn pedal(&mut self, channel: MidiChannel, controller: ControllerNumber, value: U7) {
        let events = self.receiver.control_change(channel, controller, value);
        self.events.clear();
        self.events.extend_from_slice(events);
        self.take_events();
    }

    /// A controller that stops the notes of `channel`. A release leaves those a pedal keeps, a cut
    /// lets all go; the latch empties either way, and the pedals stay where they are.
    pub(crate) fn stop(&mut self, channel: MidiChannel, stop: Stop) {
        match stop {
            // The mode messages release as All Notes Off does. The keys keep their mode.
            Stop::Release => self.pedal(channel, ControllerNumber::ALL_NOTES_OFF, U7::MIN),
            // Every strike of the channel ends, so none is left to take from the events.
            Stop::Cut => {
                self.receiver
                    .control_change(channel, ControllerNumber::ALL_SOUND_OFF, U7::MIN);
                self.down.retain(|note| note.channel != channel);
            }
        }
        self.latched.retain(|note| note.channel != channel);
    }

    /// Lets every key go.
    pub(crate) fn clear(&mut self) {
        self.receiver.reset();
        self.down.clear();
        self.latched.clear();
    }

    /// Drops the strikes the receiver released or stopped. A stopped one was evicted.
    fn take_events(&mut self) {
        for index in 0..self.events.len() {
            let id = match self.events[index] {
                Event::Release { id, .. } => id,
                Event::Stop(id) => {
                    self.evicted = self.evicted.saturating_add(1);
                    id
                }
                _ => continue,
            };
            self.receiver.end(id);
            self.down.retain(|note| note.id != id);
        }
    }
}
