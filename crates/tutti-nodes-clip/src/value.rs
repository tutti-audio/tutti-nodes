//! [`ClipValue`]: what a clip plays and where on the transport it plays it.

use crate::level::ClipFade;
use core::fmt;
use std::marker::PhantomData;
use std::sync::Arc;
use tutti_buffers::{AudioBuf, ChannelCount, Float, I24, PlanesMut};
use tutti_dsp_interpolation::Modulation;
use tutti_dsp_sample::{
    Direction, Interpolation, PlaybackPosition, Read, ReadError, ReadRate, SampleLayout,
    SamplePoint, SampleReader,
};
use tutti_timeline::TimeMap;
use tutti_units::{Beat, BeatDuration, Gain, SampleRate, Samples, Seconds};

/// The audio a clip plays, shared: a trim of a take is another [`ClipValue`] over the same audio.
///
/// It is at the session's rate, which [`set`](crate::ClipHandle::set) checks: audio at another
/// rate is converted once, before (`tutti-nodes-stream`). Float audio is of the graph's float
/// `F`; audio of the other float width cannot be given.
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
    /// The width.
    #[must_use]
    pub fn channels(&self) -> ChannelCount {
        each_format!(self, audio => audio.spec().channels.channels())
    }

    /// The rate the samples were taken at.
    #[must_use]
    pub fn sample_rate(&self) -> SampleRate {
        each_format!(self, audio => audio.spec().sample_rate)
    }

    /// The length.
    #[must_use]
    pub fn frames(&self) -> Samples {
        each_format!(self, audio => audio.frames())
    }

    /// Whether `other` is the same buffer, not an equal one.
    pub(crate) fn same(&self, other: &Self) -> bool {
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

/// The time map of a clip: where in the source it is, at each place from its start.
///
/// Source time 0 is the sample's first frame in the direction of play, whatever the layout's
/// region, and a negative source time reads silence.
#[derive(Clone, Debug)]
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

/// The audio of a clip that streams: none in the value, which is read from the source of the
/// clip's [`ClipFeeder`](crate::ClipFeeder).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Streamed;

/// How a clip reads between two frames of its audio. It matters only away from a speed of 1.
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

/// What a clip plays, and where on the transport: audio, the layout it is read by, the beat it
/// starts on, its length, its time map, its gain and its fades.
///
/// Without a [map](Self::with_map) the clip plays at its own speed from the region's start,
/// whatever the tempo. Without a [length](Self::with_length) it has no end: it goes on for as long
/// as the layout sounds.
///
/// Each frame is its sample times the [gain](Self::with_gain) times the
/// [fade-in](Self::with_fade_in) and the [fade-out](Self::with_fade_out) at its place from the
/// clip's start and end, so a seek, a wrap and an offline render give the same figures. Fades
/// that overlap multiply. Two clips with a linear fade-out and a linear fade-in over the same
/// frames sum to one.
///
/// # Examples
///
/// Two seconds of a take from beat 4, warped so that the second beat is stretched:
///
/// ```
/// use std::sync::Arc;
/// use tutti_buffers::AudioBuf;
/// use tutti_dsp_sample::SampleLayout;
/// use tutti_nodes_clip::{ClipAudio, ClipValue};
/// use tutti_nodes_clip::tutti_timeline::{SecondsPerBeat, TimeMap};
/// use tutti_units::{Beat, BeatDuration, SampleRate, Seconds};
///
/// let take = Arc::new(AudioBuf::from_mono(SampleRate::HZ_48000, &[0.0f32; 96_000]));
/// let layout = SampleLayout::new(take.frames())?;
/// let map = TimeMap::<Beat>::from_markers(
///     [
///         (BeatDuration::new(0.0), Seconds::new(0.0)),
///         (BeatDuration::new(1.0), Seconds::new(0.5)),
///     ],
///     SecondsPerBeat::new(0.4).unwrap(),
/// )?;
/// let clip: ClipValue<f32> = ClipValue::new(ClipAudio::Float(take), layout, Beat::new(4.0))
///     .with_length(BeatDuration::new(4.0))
///     .with_map(map);
/// assert_eq!(clip.start(), Beat::new(4.0));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct ClipValue<F: Float, A = ClipAudio<F>> {
    pub(crate) audio: A,
    pub(crate) layout: SampleLayout,
    pub(crate) start: Beat,
    pub(crate) length: Option<BeatDuration>,
    pub(crate) map: Option<ClipMap>,
    pub(crate) interpolation: ClipInterpolation,
    pub(crate) gain: Gain,
    pub(crate) fade_in: Option<ClipFade>,
    pub(crate) fade_out: Option<ClipFade>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float, A: Clone> Clone for ClipValue<F, A> {
    fn clone(&self) -> Self {
        Self {
            audio: self.audio.clone(),
            layout: self.layout,
            start: self.start,
            length: self.length,
            map: self.map.clone(),
            interpolation: self.interpolation,
            gain: self.gain,
            fade_in: self.fade_in,
            fade_out: self.fade_out,
            float: PhantomData,
        }
    }
}

impl<F: Float> ClipValue<F> {
    /// The clip of `audio`, read by `layout`, from beat `start` of the transport.
    #[must_use]
    pub fn new(audio: ClipAudio<F>, layout: SampleLayout, start: Beat) -> Self {
        Self::placed(audio, layout, start)
    }

    /// The audio.
    #[must_use]
    pub fn audio(&self) -> &ClipAudio<F> {
        &self.audio
    }
}

impl<F: Float> ClipValue<F, Streamed> {
    /// The clip of the source of a [`StreamedClip`](crate::StreamedClip), read by `layout`, from
    /// beat `start` of the transport.
    #[must_use]
    pub fn streamed(layout: SampleLayout, start: Beat) -> Self {
        Self::placed(Streamed, layout, start)
    }
}

impl<F: Float, A> ClipValue<F, A> {
    fn placed(audio: A, layout: SampleLayout, start: Beat) -> Self {
        Self {
            audio,
            layout,
            start,
            length: None,
            map: None,
            interpolation: ClipInterpolation::default(),
            gain: Gain::UNITY,
            fade_in: None,
            fade_out: None,
            float: PhantomData,
        }
    }

    /// Ends the clip `length` beats after its start.
    #[must_use]
    pub fn with_length(mut self, length: BeatDuration) -> Self {
        self.length = Some(length);
        self
    }

    /// Places the source through `map`, which counts from the clip's start.
    #[must_use]
    pub fn with_map(mut self, map: impl Into<ClipMap>) -> Self {
        self.map = Some(map.into());
        self
    }

    /// Reads between frames as `interpolation` says.
    #[must_use]
    pub fn with_interpolation(mut self, interpolation: ClipInterpolation) -> Self {
        self.interpolation = interpolation;
        self
    }

    /// Multiplies every frame by `gain`.
    #[must_use]
    pub fn with_gain(mut self, gain: Gain) -> Self {
        self.gain = gain;
        self
    }

    /// Fades in from the clip's first frame.
    #[must_use]
    pub fn with_fade_in(mut self, fade: ClipFade) -> Self {
        self.fade_in = Some(fade);
        self
    }

    /// Fades out to the clip's end, which a [length](Self::with_length) states: a clip without
    /// one has no end to fade to, and [`set`](crate::ClipHandle::set) refuses it.
    #[must_use]
    pub fn with_fade_out(mut self, fade: ClipFade) -> Self {
        self.fade_out = Some(fade);
        self
    }

    /// The gain.
    #[must_use]
    pub fn gain(&self) -> Gain {
        self.gain
    }

    /// The fade-in, if any.
    #[must_use]
    pub fn fade_in(&self) -> Option<ClipFade> {
        self.fade_in
    }

    /// The fade-out, if any.
    #[must_use]
    pub fn fade_out(&self) -> Option<ClipFade> {
        self.fade_out
    }

    /// The layout the audio is read by.
    #[must_use]
    pub fn layout(&self) -> SampleLayout {
        self.layout
    }

    /// The beat the clip starts on.
    #[must_use]
    pub fn start(&self) -> Beat {
        self.start
    }

    /// The beats from the start to the end, `None` for no end.
    #[must_use]
    pub fn length(&self) -> Option<BeatDuration> {
        self.length
    }

    /// The time map, `None` for the source's own speed from the region's start.
    #[must_use]
    pub fn map(&self) -> Option<&ClipMap> {
        self.map.as_ref()
    }

    /// How the clip reads between frames.
    #[must_use]
    pub fn interpolation(&self) -> ClipInterpolation {
        self.interpolation
    }

    /// The source time the region starts at, in the direction of play, of audio at `rate`.
    pub(crate) fn region_start(&self, rate: SampleRate) -> f64 {
        let region = self.layout.region();
        let first = match self.layout.direction() {
            Direction::Forward => region.start.get(),
            Direction::Reverse => self.layout.frames().get() - region.end.get(),
        };
        first as f64 / rate.get()
    }
}

/// A streamed clip's value as it is saved: everything but its audio, which the source holds.
#[cfg(feature = "serde")]
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename = "ClipValue")]
pub(crate) struct ValueForm {
    layout: SampleLayout,
    start: Beat,
    length: Option<BeatDuration>,
    map: Option<ClipMap>,
    interpolation: ClipInterpolation,
    gain: Gain,
    fade_in: Option<ClipFade>,
    fade_out: Option<ClipFade>,
}

#[cfg(feature = "serde")]
impl<F: Float> From<&ClipValue<F, Streamed>> for ValueForm {
    fn from(value: &ClipValue<F, Streamed>) -> Self {
        Self {
            layout: value.layout,
            start: value.start,
            length: value.length,
            map: value.map.clone(),
            interpolation: value.interpolation,
            gain: value.gain,
            fade_in: value.fade_in,
            fade_out: value.fade_out,
        }
    }
}

#[cfg(feature = "serde")]
impl<F: Float> From<ValueForm> for ClipValue<F, Streamed> {
    fn from(form: ValueForm) -> Self {
        Self {
            audio: Streamed,
            layout: form.layout,
            start: form.start,
            length: form.length,
            map: form.map,
            interpolation: form.interpolation,
            gain: form.gain,
            fade_in: form.fade_in,
            fade_out: form.fade_out,
            float: PhantomData,
        }
    }
}

#[cfg(feature = "serde")]
impl<F: Float> serde::Serialize for ClipValue<F, Streamed> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        ValueForm::from(self).serialize(serializer)
    }
}

#[cfg(feature = "serde")]
impl<'de, F: Float> serde::Deserialize<'de> for ClipValue<F, Streamed> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        ValueForm::deserialize(deserializer).map(Self::from)
    }
}
