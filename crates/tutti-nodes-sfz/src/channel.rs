//! What each channel has been told, and what selection and the voices read around them.

use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::{MidiChannel, U7};
use tutti_sfz::{Bank, ChannelInputs, NoteRecord, Transport, World};
use tutti_units::{Bipolar, Normalized, Seconds};

/// One channel's state, each controller by its own number.
///
/// SFZ reads all 128 controllers apart and starts them at what the file sets, so this is not a
/// General MIDI receiver's state, which pairs them and has values of its own at the start.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Channel {
    pub(crate) controllers: [Normalized; 128],
    pub(crate) wheel: Bipolar,
    pub(crate) pressure: U7,
    pub(crate) program: U7,
}

impl Channel {
    /// A channel before any message, as `bank` has it.
    pub(crate) fn initial(bank: &Bank) -> Self {
        let mut controllers = [Normalized::MIN; 128];
        for initial in bank.initial_controllers() {
            if let Some(value) = controllers.get_mut(usize::from(initial.number.get())) {
                *value = initial.value;
            }
        }
        Self {
            controllers,
            wheel: Bipolar::NEUTRAL,
            pressure: U7::MIN,
            program: U7::MIN,
        }
    }
}

impl ChannelInputs for Channel {
    fn controller(&self, number: ControllerNumber) -> Normalized {
        self.controllers[usize::from(number.get())]
    }

    fn pitch_wheel(&self) -> Bipolar {
        self.wheel
    }

    fn channel_pressure(&self) -> U7 {
        self.pressure
    }

    fn program(&self) -> U7 {
        self.program
    }
}

/// What surrounds the instrument at one message or one stretch of a block.
pub(crate) struct Surroundings<'a> {
    pub(crate) channels: &'a [Channel; 16],
    /// One channel as a note of an MPE zone reads it, with the note's pressure and third
    /// dimension.
    pub(crate) note: Option<(MidiChannel, &'a Channel)>,
    pub(crate) now: Seconds,
    pub(crate) transport: Option<Transport>,
    /// The note-ons that have a voice.
    pub(crate) sounding: &'a [NoteRecord],
}

impl World for Surroundings<'_> {
    type Channel = Channel;

    fn channel(&self, channel: MidiChannel) -> &Channel {
        match self.note {
            Some((own, state)) if own == channel => state,
            _ => &self.channels[channel.index()],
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
