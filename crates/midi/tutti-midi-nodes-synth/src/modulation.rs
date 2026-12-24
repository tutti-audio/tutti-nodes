//! What a note's channel does to it while it sounds, as the voice renders it.

use tutti_units::{Cents, Semitones};
use tutti_voice_allocation::VoiceAllocator;

use tutti_ump::midi1::MidiChannel;

/// What a note's channel has done to it, which an [`Instrument`](crate::Instrument) gives its
/// voice with each span. The default does nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Modulation {
    /// The channel's pitch: its bend and tuning, and what Controller Destination Setting adds
    /// to it.
    pub bend: Semitones,
    /// How far the voice's LFO moves the pitch either side: the Modulation Depth (CC 1) over
    /// the Modulation Depth Range (RPN 5), linear in cents (General MIDI 2 sections 3.3.2 and
    /// 3.4.4).
    pub lfo_pitch: Cents,
}

impl Modulation {
    /// What `channel` does to its notes now.
    pub(crate) fn from_channel(allocator: &VoiceAllocator, channel: MidiChannel) -> Self {
        let state = allocator.channel(channel);
        Self {
            bend: allocator.channel_pitch(channel),
            lfo_pitch: tutti_general_midi::modulation_depth_range::modulation_depth(
                state.modulation(),
                state.modulation_range(),
            ),
        }
    }
}
