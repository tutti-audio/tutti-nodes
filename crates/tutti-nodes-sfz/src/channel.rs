//! What selection and the voices read of each channel, and around it.

use tutti_midi_receiver::Receiver;
use tutti_midi1::channel_voice::NoteNumber;
use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::{MidiChannel, U7};
use tutti_sfz::{
    Bank, ChannelInputs, NoteRecord, ReceivedChannel, Transport, World,
    normalized_from_control_value,
};
use tutti_units::{Bipolar, Normalized, Seconds};

use crate::device::Zoned;

/// One channel as a voice reads it: what the receiver was told, and, for a note of an MPE zone,
/// with the note's pressure and third dimension.
#[derive(Clone, Copy)]
pub(crate) struct Channel<'a> {
    received: ReceivedChannel<'a, u32>,
    note: Option<Zoned>,
    /// Whether the channel is in a zone, where a bend is each note's pitch and the file's wheel
    /// stays at its centre.
    zoned: bool,
}

impl ChannelInputs for Channel<'_> {
    fn controller(&self, number: ControllerNumber) -> Normalized {
        match self.note.and_then(|note| note.timbre) {
            Some(timbre) if number == ControllerNumber::SOUND_CONTROLLER_5 => {
                normalized_from_control_value(timbre)
            }
            _ => self.received.controller(number),
        }
    }

    fn pitch_wheel(&self) -> Bipolar {
        if self.zoned {
            Bipolar::NEUTRAL
        } else {
            self.received.pitch_wheel()
        }
    }

    fn channel_pressure(&self) -> U7 {
        match self.note {
            Some(note) => note.pressure,
            None => self.received.channel_pressure(),
        }
    }

    fn poly_pressure(&self, key: NoteNumber) -> U7 {
        self.received.poly_pressure(key)
    }

    fn program(&self) -> U7 {
        self.received.program()
    }
}

/// What surrounds the instrument at one message or one stretch of a block.
pub(crate) struct Surroundings<'a> {
    pub(crate) receiver: &'a Receiver<u32>,
    /// The file that reads: a controller nothing was sent for is where it sets it.
    pub(crate) bank: &'a Bank,
    pub(crate) note: Option<Zoned>,
    pub(crate) now: Seconds,
    pub(crate) transport: Option<Transport>,
    /// The note-ons that have a voice.
    pub(crate) sounding: &'a [NoteRecord],
}

impl World for Surroundings<'_> {
    type Channel<'b>
        = Channel<'b>
    where
        Self: 'b;

    fn channel(&self, channel: MidiChannel) -> Channel<'_> {
        Channel {
            received: ReceivedChannel::new(self.receiver, channel, self.bank),
            note: self.note.filter(|note| note.channel == channel),
            zoned: self.receiver.manager(channel).is_some(),
        }
    }

    /// The output frame of the message or the stretch, in seconds. It is the graph's output
    /// timeline, which jumps where a committed latency change moves the node
    /// (`Io::output_follows_on`), and the node does not make the jump good: a time since an
    /// earlier message is longer by a jump forward and shorter by a jump back. So `rt_decay`
    /// takes more or fewer decibels (none where the difference is below nothing), `lotimer` and
    /// `hitimer` read the same difference, and the Active Sensing timeout comes early or late by
    /// the jump.
    fn now(&self) -> Seconds {
        self.now
    }

    fn transport(&self) -> Option<Transport> {
        self.transport
    }

    fn is_sounding(&self, record: NoteRecord) -> bool {
        self.sounding.contains(&record)
    }
}
