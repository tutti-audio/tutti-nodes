//! [`VoiceChannel`], what a voice reads of the channel its note is on.

use tutti_general_midi::key_based_instrument_control::Controls;
use tutti_ump::midi1::MidiChannel;
use tutti_ump::midi1::U7;
use tutti_ump::midi1::channel_voice::NoteNumber;
use tutti_voice_allocation::{ControllerState, VoiceAllocator};

use crate::modulation::Modulation;

/// What a note's channel has been told, which an [`Instrument`](crate::Instrument) gives the
/// note's voice with each span. A voice reads what it renders from and writes nothing back.
///
/// The host applies none of it to the voice's output: what a controller does to the sound is the
/// voice's. A [`ChannelStrip`](crate::ChannelStrip) applies General MIDI 2's level, pan and send
/// laws for a voice that has none of its own.
///
/// The note's own values come to the voice through [`NoteVoice`](tutti_voice_allocation::NoteVoice) instead: its
/// velocity, tuning and per-note controllers, Polyphonic Key Pressure among them.
#[non_exhaustive]
#[derive(Clone, Copy, Debug)]
pub struct VoiceChannel<'a> {
    /// The channel's pitch, and what its wheel and Controller Destination Setting route to the
    /// voice.
    pub modulation: Modulation,
    /// The channel's state: every Control Change
    /// ([`controller`](ControllerState::controller)), Channel Pressure
    /// ([`pressure`](ControllerState::pressure)), the pitch wheel
    /// ([`wheel`](ControllerState::wheel)) and its sensitivity
    /// ([`bend_range`](ControllerState::bend_range)), and the Assignable Controllers of
    /// SoundFont's generators ([`assignable`](ControllerState::assignable)). The wheel over its
    /// sensitivity is already in [`Modulation::bend`].
    pub controllers: &'a ControllerState,
    /// What Key-Based Instrument Control messages have set of the note's key (General MIDI 2
    /// section 4.8): a value is `Some` only where a message gave it, so a voice whose sound
    /// has a pan and sends of its own applies these to them.
    pub key_controls: Controls,
    /// The Pan of the note's key of a Rhythm Channel: what a message gave it, else the preset
    /// of General MIDI 2's Drum Set (Appendix B), for a voice that plays that sound set. `None`
    /// on a Melody Channel, and for a key its Drum Set gives no sound and no message a Pan.
    pub key_pan: Option<U7>,
}

impl<'a> VoiceChannel<'a> {
    /// The channel of a note of `key` on `channel` now, with its state read from `controllers`.
    pub(crate) fn new(
        modulation: Modulation,
        controllers: &'a ControllerState,
        allocator: &VoiceAllocator,
        channel: MidiChannel,
        key: NoteNumber,
    ) -> Self {
        Self {
            modulation,
            controllers,
            key_controls: allocator.key_controls(channel, key),
            key_pan: allocator.key_pan(channel, key),
        }
    }
}
