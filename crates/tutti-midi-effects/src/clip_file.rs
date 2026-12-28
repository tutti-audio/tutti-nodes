//! Writing a clip's notes to a MIDI Clip File.

use core::error::Error;
use core::fmt;

use tutti_midi_file::clip::{BuildError, ConfigurationHeader, SequenceData};
use tutti_midi_file::{Clip, Tick};
use tutti_ump::utility::TicksPerQuarterNote;
use tutti_units::{Beat, BeatDuration, Real};

use crate::{ClipTimeline, MidiClipConfig, MidiClipError};

/// 2^12 * 3 * 5: a division that places halves down to 1/4096, thirds and fifths of a beat exactly.
const TICKS_PER_QUARTER: TicksPerQuarterNote = TicksPerQuarterNote::new(61_440).unwrap();

/// Two ticks below this are two beats in an `f64`, and no file reaches it: its gap would be
/// [`BuildError::TooLarge`].
const FARTHEST_BOUND: Tick = Tick::new(1 << 52);

impl ClipTimeline {
    /// Returns the notes as a MIDI Clip File (M2-116), and the config to save beside it.
    ///
    /// A file places each packet on a tick, here 61,440 to a quarter note. Halves of a beat down to
    /// 1/4096, thirds and fifths are exact, and another beat, a seventh say, is rounded to the
    /// nearest tick. So save the config returned and not `config`: it is `config` with
    ///
    /// - its [`content_start`](MidiClipConfig::content_start) and its end on ticks too. A packet
    ///   before one of them stays before it, and one on or past it stays on or past it, so the clip
    ///   has the same packets when it is loaded. For that a packet can move by a tick and a half,
    ///   which is less than a frame of 48 kHz from 71 BPM on;
    /// - its [`content_start`](MidiClipConfig::content_start) later by whole beats, where packets are
    ///   before beat 0. A file has no place for those, so all packets are moved later by as much.
    ///
    /// Every packet is saved, those outside the clip's bounds too. The [`modes`](Self::modes) are
    /// not in a file: give a loaded clip its own [`with_modes`](Self::with_modes).
    ///
    /// # Errors
    ///
    /// Returns [`ClipFileError::Config`] for a config that [`check`](MidiClipConfig::check) refuses,
    /// and [`ClipFileError::File`] for packets that a file cannot have, as
    /// [`Clip::new`](tutti_midi_file::Clip::new) says: a Utility message, a text whose packets are
    /// interrupted, or a packet too far out.
    ///
    /// # Examples
    ///
    /// A clip with an upbeat, a note before its beat 0:
    ///
    /// ```
    /// use tutti_midi_effects::{ClipTimeline, MidiClipConfig};
    /// use tutti_midi_effects::tutti_midi_file::Clip;
    /// use tutti_midi_effects::tutti_midi_file::clip::Timeline;
    /// use tutti_units::{Beat, BeatDuration};
    /// # use tutti_ump::Ump;
    /// # // A MIDI 1.0 Note On and Note Off of middle C.
    /// # let on = Ump::masked([0x2090_3C64, 0, 0, 0]);
    /// # let off = Ump::masked([0x2080_3C40, 0, 0, 0]);
    ///
    /// let mut timeline = Timeline::default();
    /// timeline.packets = vec![(Beat::new(-0.5), on), (Beat::new(1.0), off)];
    /// let notes = ClipTimeline::try_from(&timeline)?;
    /// let config = MidiClipConfig::new(Beat::new(16.0))
    ///     .with_content_start(Beat::new(-0.5))
    ///     .with_length(BeatDuration::new(4.0));
    ///
    /// // Save the bytes, and the config in the app's own format.
    /// let (clip, saved) = notes.to_clip(&config)?;
    /// let bytes = clip.to_bytes();
    ///
    /// // Load.
    /// let loaded = ClipTimeline::try_from(&Clip::from_bytes(&bytes)?.timeline())?;
    /// assert_eq!(loaded.packets(), [(Beat::new(0.5), on), (Beat::new(2.0), off)]);
    /// assert_eq!(saved, config.with_content_start(Beat::new(0.5)));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn to_clip(
        &self,
        config: &MidiClipConfig,
    ) -> Result<(Clip, MidiClipConfig), ClipFileError> {
        config.check()?;
        let first = self.packets().first().map_or(Beat::ZERO, |&(beat, _)| beat);
        let start = config.content_start;
        let end = config.length.map(|length| start + length);

        let mut later = BeatDuration::new(Real::ceil(-first.get()).max(0.0));
        if is_before(first, start) && bound(start + later) == Some(Tick::new(0)) {
            // There is no tick before the start for what is before it.
            later += BeatDuration::new(1.0);
        }
        let start_tick = bound(start + later);
        let end_tick = end
            .and_then(|end| bound(end + later))
            // A clip shorter than a tick keeps what it has on the tick of its start.
            .map(|end| end.max(start_tick.map_or(Tick::new(1), next)));

        let tick_of = |beat: Beat| {
            let mut tick = Tick::from_beat(beat + later, TICKS_PER_QUARTER)?;
            if let (Some(end), Some(end_tick)) = (end, end_tick) {
                tick = if is_before(beat, end) {
                    tick.min(previous(end_tick))
                } else {
                    tick.max(end_tick)
                };
            }
            if let Some(start_tick) = start_tick
                && is_before(beat, start)
            {
                tick = tick.min(previous(start_tick));
            }
            Some(tick)
        };
        let sequence = self
            .packets()
            .iter()
            .map(|&(beat, packet)| Some((tick_of(beat)?, packet)))
            .collect::<Option<SequenceData>>()
            .ok_or(BuildError::TooLarge)?;
        let clip = Clip::new(TICKS_PER_QUARTER, ConfigurationHeader::new(), sequence)?;

        let mut saved = *config;
        saved.content_start =
            start_tick.map_or(start + later, |tick| tick.to_beats(TICKS_PER_QUARTER));
        if let Some(end_tick) = end_tick {
            saved.length = Some(end_tick.to_beats(TICKS_PER_QUARTER) - saved.content_start);
        }
        Ok((clip, saved))
    }
}

/// Whether `beat` is before a clip's bound by more than rounding. Two beats a few steps of an `f64`
/// apart are one beat: sums and some readers of decimal text leave a bound that far off.
fn is_before(beat: Beat, bound: Beat) -> bool {
    let rounding = 4.0 * f64::EPSILON * bound.get().abs();
    beat.get() < bound.get() - rounding
}

/// The tick of one of the clip's bounds, or `None` for one that all packets of a file are on the
/// same side of: before beat 0 or farther out than a file reaches.
fn bound(beat: Beat) -> Option<Tick> {
    Tick::from_beat(beat, TICKS_PER_QUARTER).filter(|&tick| tick < FARTHEST_BOUND)
}

/// The tick after one of a bound.
fn next(tick: Tick) -> Tick {
    Tick::new(tick.get() + 1)
}

/// The tick before one of a bound, for a packet before it: that bound is past tick 0.
fn previous(tick: Tick) -> Tick {
    Tick::new(tick.get().saturating_sub(1))
}

/// Why a clip cannot be written to a MIDI Clip File.
///
/// # Examples
///
/// ```
/// use tutti_midi_effects::{ClipFileError, ClipTimeline, MidiClipConfig, MidiClipError};
/// use tutti_units::Beat;
///
/// let nowhere = MidiClipConfig::new(Beat::new(f64::NAN));
/// let refused = ClipTimeline::default().to_clip(&nowhere).unwrap_err();
/// assert_eq!(refused, ClipFileError::Config(MidiClipError::Start));
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum ClipFileError {
    /// The config cannot be played.
    Config(MidiClipError),
    /// A Clip File cannot have the packets.
    File(BuildError),
}

impl fmt::Display for ClipFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Config(_) => "the clip's config cannot be played",
            Self::File(_) => "a MIDI Clip File cannot have the clip's packets",
        })
    }
}

impl Error for ClipFileError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Config(error) => Some(error),
            Self::File(error) => Some(error),
        }
    }
}

impl From<MidiClipError> for ClipFileError {
    fn from(error: MidiClipError) -> Self {
        Self::Config(error)
    }
}

impl From<BuildError> for ClipFileError {
    fn from(error: BuildError) -> Self {
        Self::File(error)
    }
}
