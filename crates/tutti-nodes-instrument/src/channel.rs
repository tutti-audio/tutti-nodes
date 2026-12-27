//! [`VoiceChannel`], what a voice reads of the channel its note is on.

use tutti_general_midi::key_based_instrument_control::Controls;
use tutti_ump::midi1::MidiChannel;
use tutti_ump::midi1::U7;
use tutti_ump::midi1::channel_voice::NoteNumber;
use tutti_voice_allocation::{ChannelSettings, VoiceAllocator};

use crate::modulation::Modulation;

/// What a note's MIDI channel says, given to the note's voice while it renders.
///
/// A voice reads what it needs and writes nothing back. The instrument applies none of it to the
/// voice's output: what a controller does to the sound is up to the voice. A
/// [`ChannelStrip`](crate::ChannelStrip) applies General MIDI 2's volume, pan and send laws for a
/// voice that has none of its own.
///
/// The note's own values, such as its velocity, tuning and Polyphonic Key Pressure, come through
/// [`NoteVoice`](tutti_voice_allocation::NoteVoice) instead.
///
/// See [`InstrumentVoice`](crate::InstrumentVoice) for an example.
#[non_exhaustive]
#[derive(Clone, Copy, Debug)]
pub struct VoiceChannel<'a> {
    /// The channel's pitch, and what its wheel and controllers are set to move.
    pub modulation: Modulation,
    /// The channel's whole state, as it acts.
    ///
    /// A Control Change that Controller Destination Setting routes, and its LSB, read as at the
    /// channel's start: it does the work of its destinations alone (General MIDI 2 section
    /// 4.6.2).
    ///
    /// That is every Control Change ([`controller`](ChannelSettings::controller)), Channel Pressure
    /// ([`pressure`](ChannelSettings::pressure)), the pitch wheel
    /// ([`pitch_bend`](ChannelSettings::pitch_bend)) and its sensitivity
    /// ([`pitch_bend_sensitivity`](ChannelSettings::pitch_bend_sensitivity)), and the Assignable
    /// Controllers of SoundFont's generators ([`assignable`](ChannelSettings::assignable)).
    ///
    /// The wheel, over its sensitivity, is already part of [`Modulation::bend`].
    pub controllers: &'a ChannelSettings,
    /// What Key-Based Instrument Control messages have set for the note's key (General MIDI 2
    /// section 4.8).
    ///
    /// A value is `Some` only where a message gave it. A voice whose sound has its own pan and
    /// sends applies these to them.
    pub key_controls: Controls,
    /// The pan of this drum key, on a Rhythm Channel.
    ///
    /// It is what a message gave, else the preset of General MIDI 2's Drum Set (Appendix B), for a
    /// voice that plays that set of sounds. `None` on a Melody Channel, and for a key with no sound
    /// in that set and no message.
    pub key_pan: Option<U7>,
}

impl<'a> VoiceChannel<'a> {
    /// The channel of a note of `key` on `channel` now, with its state read from `controllers`.
    pub(crate) fn new(
        modulation: Modulation,
        controllers: &'a ChannelSettings,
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
