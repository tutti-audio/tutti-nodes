//! The settings of a SoundFont instrument.

use core::num::NonZeroUsize;

use tutti_nodes_instrument::InstrumentConfig;
use tutti_nodes_instrument::tutti_universal_sysex::tuning::KeyTable;
use tutti_nodes_instrument::tutti_voice_allocation::tutti_midi_set::Set;
use tutti_ump::Group;
use tutti_ump::midi1::MidiChannel;
use tutti_voice_allocation::VoiceConfig;

/// The settings a SoundFont instrument is made with, by
/// [`soundfont_instrument`](crate::soundfont_instrument).
///
/// The default is what a General MIDI file needs: Channel 10 is a Rhythm Channel, where each key
/// is a drum, and 64 voices can sound at once. A [`VoiceConfig`] on its own is a plain
/// synthesizer's, with no drums and 8 voices: it would play a file's drums as notes of the
/// channel's program. So there is no conversion from one, or from an [`InstrumentConfig`].
///
/// Change what you need in [`voices`](Self::voices) with its `with_` methods. A new
/// [`VoiceConfig`] in its place has no Rhythm Channel.
///
/// With the `serde` feature, a setting missing from saved data takes its value from this default.
/// Inside saved [`voices`](Self::voices) it takes [`VoiceConfig`]'s, so voices written by hand
/// name their Rhythm Channels.
///
/// # Channel 10 as a Melody Channel
///
/// Give it no Rhythm Channel. A General MIDI System On, which many files start with, makes
/// Channel 10 a Rhythm Channel all the same, and so does a Bank Select of 78H there
/// ([`VoiceConfig::rhythm_channels`], [`VoiceConfig::switchable_channels`]).
///
/// ```
/// use tutti_nodes_soundfont::SoundFontConfig;
/// use tutti_nodes_soundfont::tutti_voice_allocation::tutti_midi_set::Set;
///
/// let mut config = SoundFontConfig::default();
/// config.voices = config.voices.with_rhythm_channels(Set::EMPTY);
/// ```
///
/// # Examples
///
/// ```
/// use core::num::NonZeroUsize;
/// use tutti_nodes_soundfont::SoundFontConfig;
/// use tutti_nodes_soundfont::tutti_ump::midi1::MidiChannel;
///
/// let ten = MidiChannel::new(9).unwrap(); // counted from 0
/// let mut config = SoundFontConfig::default();
/// assert!(config.voices.rhythm_channels.contains(ten));
/// assert_eq!(config.voices.polyphony.get(), 64);
///
/// config.voices = config.voices.with_polyphony(NonZeroUsize::new(128).unwrap());
/// assert!(config.voices.rhythm_channels.contains(ten));
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct SoundFontConfig {
    /// Which note goes to which voice: how many sound at once, the Rhythm Channels, pedals and the
    /// like. A *voice* is one region sounding one note, so one note can take several. Its
    /// [`device`](VoiceConfig::device) is the device ID of the instrument's Universal System
    /// Exclusive messages. [`exclusive_groups`](VoiceConfig::exclusive_groups) is on whatever is
    /// set here.
    pub voices: VoiceConfig,
    /// The Group (a set of 16 MIDI channels) whose messages the instrument reads, the first by
    /// default.
    pub group: Group,
    /// The one channel whose channel voice messages the instrument plays, or `None`, the default,
    /// for every channel of its Group.
    pub channel: Option<MidiChannel>,
    /// The tuning the instrument starts in, as [`InstrumentConfig::tuning`].
    pub tuning: Option<KeyTable>,
}

impl SoundFontConfig {
    /// The settings of the [`Instrument`](tutti_nodes_instrument::Instrument) behind the node.
    pub(crate) fn instrument(self) -> InstrumentConfig {
        InstrumentConfig {
            // A region's exclusive class needs it (SoundFont 2.04 section 8.1.2, generator 57).
            voices: self.voices.with_exclusive_groups(true),
            group: self.group,
            channel: self.channel,
            tuning: self.tuning,
        }
    }
}

impl Default for SoundFontConfig {
    fn default() -> Self {
        let ten = MidiChannel::new(9).expect("a channel, counted from 0");
        Self {
            voices: VoiceConfig::poly(const { NonZeroUsize::new(64).unwrap() })
                .with_rhythm_channels([ten].into_iter().collect::<Set<_>>()),
            group: Group::MIN,
            channel: None,
            tuning: None,
        }
    }
}
