//! Packets of one channel, and an output that can refuse.

use assert_no_alloc::assert_no_alloc;
use tutti_midi_effects::Transpose;
use tutti_midi1::channel_voice::{self, NoteNumber};
use tutti_midi1::{MidiChannel, U7};
use tutti_ump::midi2::{Attribute, ChannelVoice, Pitch, Velocity};
use tutti_ump::{Message, Ump};

pub(crate) fn note(number: u8) -> NoteNumber {
    NoteNumber::new(number).unwrap()
}

pub(crate) fn channel(number: u8) -> MidiChannel {
    MidiChannel::new(number).unwrap()
}

pub(crate) fn midi1(voice: channel_voice::Message) -> Ump {
    Ump::from(Message::midi1(channel(0), voice))
}

pub(crate) fn midi2(voice: ChannelVoice) -> Ump {
    Ump::from(Message::midi2(channel(0), voice))
}

/// A MIDI 1.0 Note On.
pub(crate) fn on(number: u8) -> Ump {
    midi1(channel_voice::Message::note_on(
        note(number),
        U7::new(100).unwrap(),
    ))
}

/// A MIDI 1.0 Note Off.
pub(crate) fn off(number: u8) -> Ump {
    midi1(channel_voice::Message::note_off(
        note(number),
        U7::new(30).unwrap(),
    ))
}

pub(crate) fn control(controller: u8, value: u8) -> Ump {
    midi1(channel_voice::Message::ControlChange {
        controller: tutti_midi1::control_change::ControllerNumber::new(controller).unwrap(),
        value: U7::new(value).unwrap(),
    })
}

/// A MIDI 2.0 Note On told its pitch in semitones by Attribute Pitch 7.9.
pub(crate) fn on_at_pitch(number: u8, pitch: u8) -> Ump {
    midi2(ChannelVoice::NoteOn {
        note: note(number),
        velocity: Velocity::new(0x9000),
        attribute: Attribute::Pitch7_9(Pitch::from(note(pitch))),
    })
}

/// What an effect emitted, and how many more packets the output takes.
pub(crate) struct Out {
    packets: Vec<Ump>,
    room: usize,
}

impl Out {
    pub(crate) fn new() -> Self {
        Self {
            packets: Vec::with_capacity(1024),
            room: usize::MAX,
        }
    }

    /// The output takes `room` more packets and refuses the rest.
    pub(crate) fn take_only(&mut self, room: usize) {
        self.room = room;
    }

    fn take(packets: &mut Vec<Ump>, room: &mut usize, packet: Ump) -> bool {
        if *room == 0 {
            return false;
        }
        *room -= 1;
        assert!(packets.len() < packets.capacity());
        packets.push(packet);
        true
    }

    pub(crate) fn receive(&mut self, effect: &mut Transpose, packet: Ump) {
        let Self { packets, room } = self;
        assert_no_alloc(|| effect.receive(packet, |p| Self::take(packets, room, p)));
    }

    pub(crate) fn flush(&mut self, effect: &mut Transpose) {
        let Self { packets, room } = self;
        assert_no_alloc(|| effect.flush(|p| Self::take(packets, room, p)));
    }

    pub(crate) fn release_all(&mut self, effect: &mut Transpose) {
        let Self { packets, room } = self;
        assert_no_alloc(|| effect.release_all(|p| Self::take(packets, room, p)));
    }

    /// What was emitted since the last call.
    pub(crate) fn drain(&mut self) -> Vec<Ump> {
        let drained = self.packets.clone();
        self.packets.clear();
        drained
    }
}
