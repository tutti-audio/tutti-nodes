//! [`MidiClipConfig`]: a clip's content and the place it has in the song.

use core::error::Error;
use core::fmt;

use tutti_units::{Beat, BeatDuration};

use crate::clip::ClipTimeline;

/// A MIDI clip: what a [`ClipPlayer`](crate::ClipPlayer) plays, and where in the song.
///
/// The clip starts on beat [`start`](Self::start) of the song and lasts its
/// [`length`](Self::length). On its first beat it plays the
/// [`content`](Self::content) from beat [`content_start`](Self::content_start). So a packet on
/// content beat `b` plays on song beat `start + (b - content_start)`, while that is before the
/// clip's end. A packet at or past the end is not sent. What the content has before
/// `content_start` is not played, but its settings are chased (see
/// [`ClipPlayer`](crate::ClipPlayer#a-clips-edges)).
///
/// The content is shared: a clone copies no packet. Two clips that trim or split one take are two
/// configs over one content.
///
/// # Examples
///
/// The second bar of a take, placed on beat 16:
///
/// ```
/// use tutti_midi_effects::{ClipTimeline, MidiClipConfig};
/// use tutti_units::{Beat, BeatDuration};
///
/// let take = ClipTimeline::default();
/// let clip = MidiClipConfig::new(take, Beat::new(16.0))
///     .with_content_start(Beat::new(4.0))
///     .with_length(BeatDuration::new(4.0));
/// assert_eq!(clip.check(), Ok(()));
/// ```
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct MidiClipConfig {
    /// The packets, each on a beat of the content.
    pub content: ClipTimeline,
    /// The song beat on which the clip starts.
    pub start: Beat,
    /// The content beat that plays on [`start`](Self::start).
    pub content_start: Beat,
    /// How long the clip lasts, or `None` for a clip with no end.
    pub length: Option<BeatDuration>,
}

impl MidiClipConfig {
    /// Creates a clip that plays `content` from its beat 0, from song beat `start`, with no end.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::{ClipTimeline, MidiClipConfig};
    /// use tutti_units::Beat;
    ///
    /// let clip = MidiClipConfig::new(ClipTimeline::default(), Beat::new(4.0));
    /// assert_eq!((clip.content_start, clip.length), (Beat::ZERO, None));
    /// ```
    #[must_use]
    pub fn new(content: ClipTimeline, start: Beat) -> Self {
        Self {
            content,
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
    /// use tutti_midi_effects::{ClipTimeline, MidiClipConfig};
    /// use tutti_units::Beat;
    ///
    /// let clip = MidiClipConfig::new(ClipTimeline::default(), Beat::ZERO)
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
    /// use tutti_midi_effects::{ClipTimeline, MidiClipConfig};
    /// use tutti_units::{Beat, BeatDuration};
    ///
    /// let clip = MidiClipConfig::new(ClipTimeline::default(), Beat::ZERO)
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
    /// applying what the description changed keeps what was set beside it. A content differs
    /// also when it is made for other [modes](ClipTimeline::modes).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::{ClipTimeline, MidiClipConfig};
    /// use tutti_units::{Beat, BeatDuration};
    ///
    /// let described = MidiClipConfig::new(ClipTimeline::default(), Beat::ZERO);
    /// let longer = described.clone().with_length(BeatDuration::new(8.0));
    ///
    /// // The clip was moved through its controls.
    /// let mut config = described.clone();
    /// config.start = Beat::new(4.0);
    /// config.apply_changes(&described, &longer);
    /// assert_eq!(config.start, Beat::new(4.0));
    /// assert_eq!(config.length, longer.length);
    /// ```
    pub fn apply_changes(&mut self, from: &Self, to: &Self) {
        // Every field by name, so that a new one does not compile until it is applied here.
        let Self {
            content,
            start,
            content_start,
            length,
        } = to;
        if *content != from.content {
            self.content = content.clone();
        }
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
    /// use tutti_midi_effects::{ClipTimeline, MidiClipConfig, MidiClipError};
    /// use tutti_units::{Beat, BeatDuration};
    ///
    /// let clip = MidiClipConfig::new(ClipTimeline::default(), Beat::ZERO);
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
/// use tutti_midi_effects::{ClipTimeline, MidiClipConfig, MidiClipError};
/// use tutti_units::Beat;
///
/// let clip = MidiClipConfig::new(ClipTimeline::default(), Beat::new(f64::INFINITY));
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
