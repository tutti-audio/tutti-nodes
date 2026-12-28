//! [`MidiClipConfig`]: the place a clip has in the song.

use core::error::Error;
use core::fmt;

use tutti_units::{Beat, BeatDuration};

/// Where in the song a MIDI clip is: with its notes, a [`ClipTimeline`](crate::ClipTimeline), what
/// a [`ClipPlayer`](crate::ClipPlayer) plays.
///
/// The clip starts on beat [`start`](Self::start) of the song and lasts its
/// [`length`](Self::length). On its first beat it plays its notes from their beat
/// [`content_start`](Self::content_start). So a packet on beat `b` of the notes plays on song beat
/// `start + (b - content_start)`, while that is before the clip's end. A packet at or past the end
/// is not sent. What the notes have before `content_start` is not played, but its settings are
/// chased (see [`ClipPlayer`](crate::ClipPlayer#a-clips-edges)).
///
/// The notes are not part of it, so two clips that trim or split one take are two configs beside
/// one [`ClipTimeline`](crate::ClipTimeline), whose clones share its packets.
///
/// # Examples
///
/// The second bar of a take, placed on beat 16:
///
/// ```
/// use tutti_midi_effects::MidiClipConfig;
/// use tutti_units::{Beat, BeatDuration};
///
/// let clip = MidiClipConfig::new(Beat::new(16.0))
///     .with_content_start(Beat::new(4.0))
///     .with_length(BeatDuration::new(4.0));
/// assert_eq!(clip.check(), Ok(()));
/// ```
///
/// # Saving a clip
///
/// With the `serde` feature the config is saved as its three fields. A [`ClipTimeline`] is not:
/// the saved form of notes is the MIDI Clip File (M2-116), a
/// [`Clip`](tutti_midi_file::Clip), whose [`to_bytes`](tutti_midi_file::Clip::to_bytes) and
/// [`from_bytes`](tutti_midi_file::Clip::from_bytes) an app keeps beside the config. A file places
/// each packet on a tick, so notes that are on beats go through
/// [`Tick::from_beat`](tutti_midi_file::Tick::from_beat), which rounds a beat to the nearest tick
/// of the file's division.
///
/// ```
/// # #[cfg(feature = "serde")]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use tutti_midi_effects::{ClipTimeline, MidiClipConfig};
/// use tutti_midi_effects::tutti_midi_file::{Clip, Tick};
/// use tutti_midi_effects::tutti_midi_file::clip::{ConfigurationHeader, SequenceData};
/// use tutti_ump::Ump;
/// use tutti_ump::utility::TicksPerQuarterNote;
/// use tutti_units::{Beat, BeatDuration};
///
/// // A MIDI 1.0 Note On and Note Off of middle C, on beats.
/// let notes = [
///     (Beat::new(0.5), Ump::masked([0x2090_3C64, 0, 0, 0])),
///     (Beat::new(1.5), Ump::masked([0x2080_3C40, 0, 0, 0])),
/// ];
/// let config = MidiClipConfig::new(Beat::new(16.0)).with_length(BeatDuration::new(4.0));
///
/// // Save: the notes as a Clip File, the config in the app's own format (JSON here).
/// let division = TicksPerQuarterNote::new(960).expect("a division");
/// let sequence = notes
///     .iter()
///     .map(|&(beat, packet)| Some((Tick::from_beat(beat, division)?, packet)))
///     .collect::<Option<SequenceData>>()
///     .expect("beats from 0 on");
/// let bytes = Clip::new(division, ConfigurationHeader::new(), sequence)?.to_bytes();
/// let json = serde_json::to_string(&config)?;
///
/// // Load.
/// let loaded = ClipTimeline::try_from(&Clip::from_bytes(&bytes)?.timeline())?;
/// assert_eq!(loaded.packets(), notes);
/// assert_eq!(serde_json::from_str::<MidiClipConfig>(&json)?, config);
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "serde"))]
/// # fn main() {}
/// ```
///
/// [`ClipTimeline`]: crate::ClipTimeline
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct MidiClipConfig {
    /// The song beat on which the clip starts.
    pub start: Beat,
    /// The beat of the notes that plays on [`start`](Self::start).
    pub content_start: Beat,
    /// How long the clip lasts, or `None` for a clip with no end.
    pub length: Option<BeatDuration>,
}

impl MidiClipConfig {
    /// Creates a clip that plays its notes from their beat 0, from song beat `start`, with no
    /// end.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::MidiClipConfig;
    /// use tutti_units::Beat;
    ///
    /// let clip = MidiClipConfig::new(Beat::new(4.0));
    /// assert_eq!((clip.content_start, clip.length), (Beat::ZERO, None));
    /// ```
    #[must_use]
    pub fn new(start: Beat) -> Self {
        Self {
            start,
            content_start: Beat::ZERO,
            length: None,
        }
    }

    /// Sets [`content_start`](Self::content_start).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::MidiClipConfig;
    /// use tutti_units::Beat;
    ///
    /// let clip = MidiClipConfig::new(Beat::ZERO)
    ///     .with_content_start(Beat::new(1.0));
    /// assert_eq!(clip.content_start, Beat::new(1.0));
    /// ```
    #[must_use]
    pub fn with_content_start(mut self, content_start: Beat) -> Self {
        self.content_start = content_start;
        self
    }

    /// Sets [`length`](Self::length).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::MidiClipConfig;
    /// use tutti_units::{Beat, BeatDuration};
    ///
    /// let clip = MidiClipConfig::new(Beat::ZERO)
    ///     .with_length(BeatDuration::new(8.0));
    /// assert_eq!(clip.length, Some(BeatDuration::new(8.0)));
    /// ```
    #[must_use]
    pub fn with_length(mut self, length: BeatDuration) -> Self {
        self.length = Some(length);
        self
    }

    /// Takes from `to` each field in which it differs from `from`, and leaves the others as they
    /// are.
    ///
    /// It is for a program that describes its clips and changes them through their controls too:
    /// applying what the description changed keeps what was set beside it. The `set_changes` of the
    /// controls of a `MidiClip` node (`tutti-nodes-midi`) does that in one step, with the notes.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::MidiClipConfig;
    /// use tutti_units::{Beat, BeatDuration};
    ///
    /// let described = MidiClipConfig::new(Beat::ZERO);
    /// let longer = described.with_length(BeatDuration::new(8.0));
    ///
    /// // The clip was moved through its controls.
    /// let mut config = described;
    /// config.start = Beat::new(4.0);
    /// config.apply_changes(&described, &longer);
    /// assert_eq!(config.start, Beat::new(4.0));
    /// assert_eq!(config.length, longer.length);
    /// ```
    pub fn apply_changes(&mut self, from: &Self, to: &Self) {
        // Every field by name, so that a new one does not compile until it is applied here.
        let Self {
            start,
            content_start,
            length,
        } = to;
        if *start != from.start {
            self.start = *start;
        }
        if *content_start != from.content_start {
            self.content_start = *content_start;
        }
        if *length != from.length {
            self.length = *length;
        }
    }

    /// Returns whether a clip can be played as this one says.
    ///
    /// A [`ClipPlayer`](crate::ClipPlayer) given one that cannot plays nothing of it.
    ///
    /// # Errors
    ///
    /// Returns [`MidiClipError::Start`] or [`MidiClipError::ContentStart`] for a beat that is not
    /// finite, and [`MidiClipError::Length`] for a length that is not above zero and finite.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::{MidiClipConfig, MidiClipError};
    /// use tutti_units::{Beat, BeatDuration};
    ///
    /// let clip = MidiClipConfig::new(Beat::ZERO);
    /// let length = BeatDuration::new(0.0);
    /// assert_eq!(
    ///     clip.with_length(length).check(),
    ///     Err(MidiClipError::Length { length })
    /// );
    /// ```
    pub fn check(&self) -> Result<(), MidiClipError> {
        if !self.start.get().is_finite() {
            return Err(MidiClipError::Start);
        }
        if !self.content_start.get().is_finite() {
            return Err(MidiClipError::ContentStart);
        }
        match self.length {
            Some(length) if !(length.get() > 0.0 && length.get().is_finite()) => {
                Err(MidiClipError::Length { length })
            }
            _ => Ok(()),
        }
    }
}

/// Why a [`MidiClipConfig`] cannot be played.
///
/// # Examples
///
/// ```
/// use tutti_midi_effects::{MidiClipConfig, MidiClipError};
/// use tutti_units::Beat;
///
/// let clip = MidiClipConfig::new(Beat::new(f64::INFINITY));
/// assert_eq!(clip.check(), Err(MidiClipError::Start));
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum MidiClipError {
    /// The start is not a finite beat.
    Start,
    /// The content's start is not a finite beat.
    ContentStart,
    /// The length is not above zero and finite.
    Length {
        /// The length given.
        length: BeatDuration,
    },
}

impl fmt::Display for MidiClipError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Start => f.write_str("the start of a clip is a finite beat"),
            Self::ContentStart => f.write_str("the content of a clip starts at a finite beat"),
            Self::Length { length } => write!(f, "a clip cannot be {length:?} long"),
        }
    }
}

impl Error for MidiClipError {}
