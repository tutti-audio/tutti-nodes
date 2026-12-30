//! The audio in memory a clip reads, and how it is read.

use core::fmt;
use std::sync::Arc;
use tutti_buffers::{AudioBuf, ChannelCount, ChannelMap, Float, I24, PlanesMut};
use tutti_dsp_interpolation::Modulation;
use tutti_dsp_sample::{
    Interpolation, PlaybackPosition, Read, ReadError, ReadRate, SamplePoint, SampleReader,
};
use tutti_timeline::TimeMap;
use tutti_units::{Beat, SampleRate, Samples, Seconds};

/// The audio a clip plays. It is shared, so a clone is cheap.
///
/// It makes a [`ClipSound`](crate::ClipSound) by `From`. The audio is at your program's sample
/// rate, which [`Clip::new`](crate::Clip::new) checks: convert audio at another rate once, before
/// (`tutti-stream`'s `Conversion`).
///
/// Float audio is of the graph's float `F`. Audio of the other float width cannot be given.
pub enum ClipAudio<F: Float> {
    /// Samples in the graph's float.
    Float(Arc<AudioBuf<F>>),
    /// 16-bit samples.
    I16(Arc<AudioBuf<i16>>),
    /// 24-bit samples.
    I24(Arc<AudioBuf<I24>>),
    /// 32-bit samples.
    I32(Arc<AudioBuf<i32>>),
}

/// Gives `$with` the buffer of whichever format the audio holds.
macro_rules! each_format {
    ($audio:expr, $buffer:ident => $with:expr) => {
        match $audio {
            ClipAudio::Float($buffer) => $with,
            ClipAudio::I16($buffer) => $with,
            ClipAudio::I24($buffer) => $with,
            ClipAudio::I32($buffer) => $with,
        }
    };
}

impl<F: Float> ClipAudio<F> {
    /// The layout of the channels.
    pub(crate) fn channel_map(&self) -> ChannelMap {
        each_format!(self, audio => audio.spec().channels)
    }

    /// Returns the number of channels.
    #[must_use]
    pub fn channels(&self) -> ChannelCount {
        each_format!(self, audio => audio.spec().channels.channels())
    }

    /// Returns the rate the samples were taken at.
    #[must_use]
    pub fn sample_rate(&self) -> SampleRate {
        each_format!(self, audio => audio.spec().sample_rate)
    }

    /// Returns the length.
    #[must_use]
    pub fn frames(&self) -> Samples {
        each_format!(self, audio => audio.frames())
    }

    /// Whether `other` is the same buffer, not an equal one.
    pub(crate) fn is_same_audio(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Float(a), Self::Float(b)) => Arc::ptr_eq(a, b),
            (Self::I16(a), Self::I16(b)) => Arc::ptr_eq(a, b),
            (Self::I24(a), Self::I24(b)) => Arc::ptr_eq(a, b),
            (Self::I32(a), Self::I32(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl<F: Float + SamplePoint<F>> ClipAudio<F> {
    /// [`SampleReader::read`] over the samples.
    pub(crate) fn read(
        &self,
        reader: &mut SampleReader,
        interpolation: Interpolation<'_, F>,
        rate: ReadRate,
        modulation: Modulation<'_, F>,
        out: &mut PlanesMut<'_, F>,
    ) -> Result<Read, ReadError> {
        each_format!(self, audio => reader.read(
            audio.as_planes(),
            interpolation,
            rate,
            modulation,
            out,
        ))
    }

    /// [`SampleReader::read_along`] over the samples.
    pub(crate) fn read_along(
        &self,
        reader: &SampleReader,
        interpolation: Interpolation<'_, F>,
        positions: &[PlaybackPosition],
        out: &mut PlanesMut<'_, F>,
        missing: &mut [bool],
    ) -> Result<(), ReadError> {
        each_format!(self, audio => reader
            .read_along(&audio.as_planes(), interpolation, positions, out, missing)
            .map(|_| ()))
    }
}

impl<F: Float> Clone for ClipAudio<F> {
    fn clone(&self) -> Self {
        match self {
            Self::Float(audio) => Self::Float(Arc::clone(audio)),
            Self::I16(audio) => Self::I16(Arc::clone(audio)),
            Self::I24(audio) => Self::I24(Arc::clone(audio)),
            Self::I32(audio) => Self::I32(Arc::clone(audio)),
        }
    }
}

impl<F: Float> fmt::Debug for ClipAudio<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClipAudio")
            .field("channels", &self.channels())
            .field("frames", &self.frames())
            .field("sample_rate", &self.sample_rate())
            .finish_non_exhaustive()
    }
}

/// A time map: where in the audio a clip is, at each point from its start.
///
/// It is how a clip is played at another speed, or *warped* (its parts stretched to fit the beat).
///
/// Source time 0 is the sample's first frame in the direction of play, whatever the layout's
/// region, and a negative source time reads silence.
///
/// # Examples
///
/// A take *warped* so that its first half second lasts one beat, whatever the tempo:
///
/// ```
/// use tutti_nodes_clip::ClipMap;
/// use tutti_nodes_clip::tutti_timeline::{SecondsPerBeat, TimeMap};
/// use tutti_units::{Beat, BeatDuration, Seconds};
///
/// let warp = TimeMap::<Beat>::from_markers(
///     [
///         (BeatDuration::new(0.0), Seconds::new(0.0)),
///         (BeatDuration::new(1.0), Seconds::new(0.5)),
///     ],
///     SecondsPerBeat::new(0.4).unwrap(), // seconds of source per beat after the last marker
/// )?;
/// let map = ClipMap::from(warp); // or give `warp` to `ClipConfig::with_map`
/// assert!(matches!(map, ClipMap::Beats(_)));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ClipMap {
    /// Over seconds from the clip's start, by the tempo map in force: the source plays at the
    /// slope's speed whatever the tempo.
    Seconds(Arc<TimeMap<Seconds>>),
    /// Over beats from the clip's start: the source follows the tempo.
    Beats(Arc<TimeMap<Beat>>),
}

impl From<TimeMap<Seconds>> for ClipMap {
    fn from(map: TimeMap<Seconds>) -> Self {
        Self::Seconds(Arc::new(map))
    }
}

impl From<TimeMap<Beat>> for ClipMap {
    fn from(map: TimeMap<Beat>) -> Self {
        Self::Beats(Arc::new(map))
    }
}

/// How a clip reads between two frames of its audio.
///
/// It matters only at a speed other than 1.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ClipInterpolation {
    /// The Catmull-Rom cubic. It does not band-limit: above a speed of 1, what it reads folds.
    #[default]
    Cubic,
    /// A windowed sinc (a Blackman-Harris window of half-width 8) whose cutoff follows the speed,
    /// up to the next power of two at or above the fastest speed of the clip when it is set, 2 at
    /// the least and 512 at the most. A tempo change that takes a beat map past that bound
    /// aliases.
    Sinc,
}
