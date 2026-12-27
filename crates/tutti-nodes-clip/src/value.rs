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

/// The audio a clip plays. It is shared, so a clone is cheap.
///
/// A trim of a take is another [`ClipValue`] over the same audio. The audio is at your program's
/// sample rate, which [`set`](crate::ClipHandle::set) checks: convert audio at another rate once,
/// before (`tutti-nodes-stream`).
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
/// let map = ClipMap::from(warp); // or give `warp` to `ClipValue::with_map`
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

/// Marks a [`ClipValue`] that holds no audio, because a source is read while it plays.
///
/// The audio comes from the source of the clip's [`ClipFeeder`](crate::ClipFeeder).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Streamed;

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

/// What a clip plays and where: the audio, the start beat and how it is read.
///
/// Without a [map](Self::with_map) the clip plays at its own speed from the region's start,
/// whatever the tempo. Without a [length](Self::with_length) it has no end: it goes on for as long
/// as the layout sounds.
///
/// # Examples
///
/// Twice as fast, at half volume, with a fade-in of 48 frames (1 ms):
///
/// ```
/// use std::sync::Arc;
/// use tutti_buffers::{AudioBuf, ChannelMap};
/// use tutti_dsp_interpolation::Law;
/// use tutti_dsp_sample::SampleLayout;
/// use tutti_nodes_clip::tutti_timeline::{SecondsPerSecond, Segment, TimeMap};
/// use tutti_nodes_clip::tutti_timeline::{Playback, Transport};
/// use tutti_nodes_clip::{
///     Clip, ClipAudio, ClipFade, ClipInterpolation, ClipValue, TransportPublisher,
/// };
/// use tutti_tempo::TempoMap;
/// use tutti_units::{Beat, BeatDuration, Bpm, Frame, Gain, SampleRate, Samples, Seconds};
/// # use tutti_graph_node::testing::NodeRig;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
///
/// // Frame `n` of the take is `n / 1000`.
/// let ramp: Vec<f32> = (0..1000).map(|n| n as f32 / 1000.0).collect();
/// let take = Arc::new(AudioBuf::from_mono(SampleRate::HZ_48000, &ramp));
/// let layout = SampleLayout::new(take.frames())?;
///
/// // Two seconds of source for each second played.
/// let double: TimeMap<Seconds> = TimeMap::new([Segment {
///     start: Seconds::new(0.0),
///     source: Seconds::new(0.0),
///     slope: SecondsPerSecond::new(2.0).unwrap(),
/// }])?;
/// let value = ClipValue::new(ClipAudio::Float(take), layout, Beat::ZERO)
///     .with_length(BeatDuration::new(4.0))
///     .with_map(double)
///     .with_interpolation(ClipInterpolation::Sinc)
///     .with_interpolation(ClipInterpolation::Cubic) // the default
///     .with_gain(Gain::new(0.5))
///     .with_fade_in(ClipFade::new(Seconds::new(0.001), Law::Linear))
///     .with_fade_out(ClipFade::new(Seconds::new(0.001), Law::Linear));
/// assert_eq!(value.gain(), Gain::new(0.5));
/// assert_eq!(value.length(), Some(BeatDuration::new(4.0)));
///
/// # let config = RenderConfig::default();
/// # let transport = Transport::new(
/// #     TempoMap::constant(Bpm::new(120.0).unwrap()),
/// #     Default::default(),
/// #     SampleRate::HZ_48000,
/// #     Samples::new(512),
/// # )
/// # .with_playback(Playback::Playing { since: Frame::ZERO, from: Beat::ZERO })?;
/// # let transport = TransportPublisher::new(transport);
/// let (mut clip, mut handle) = Clip::<f32>::new(&config, ChannelMap::MONO, &transport);
/// handle.set(value)?;
/// # let mut rig = NodeRig::prepare(&mut clip, config)?;
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// # rig.run(Samples::new(128), start)?;
/// # let [port] = rig.declaration().audio_outputs().indices()?;
/// # let out = rig.audio_output(port);
/// // Frame 100 plays frame 200 of the take, 0.2, at half volume.
/// assert!((out.plane(0)[100] - 0.1).abs() < 1e-6);
/// // Frame 24 is half way up the fade: half of 0.048, at half volume.
/// assert!((out.plane(0)[24] - 0.012).abs() < 1e-6);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Gain and fades
///
/// Each frame is its sample times the [gain](Self::with_gain) times the
/// [fade-in](Self::with_fade_in) and the [fade-out](Self::with_fade_out) at its place from the
/// clip's start and end. So a seek, a loop and an export to a file give the same figures.
///
/// Fades that overlap multiply. Two clips with a linear fade-out and a linear fade-in over the same
/// frames add up to one.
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
    /// Creates the clip of `audio`, read by `layout`, from beat `start` of the transport.
    ///
    /// See the [type's example](ClipValue#examples).
    #[must_use]
    pub fn new(audio: ClipAudio<F>, layout: SampleLayout, start: Beat) -> Self {
        Self::placed(audio, layout, start)
    }

    /// Returns the audio.
    #[must_use]
    pub fn audio(&self) -> &ClipAudio<F> {
        &self.audio
    }
}

impl<F: Float> ClipValue<F, Streamed> {
    /// Creates the clip of the source of a [`StreamedClip`](crate::StreamedClip), from beat
    /// `start`.
    ///
    /// The source is read by `layout`. See [`StreamedClip`](crate::StreamedClip#examples).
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
    ///
    /// See the [type's example](ClipValue#examples).
    #[must_use]
    pub fn with_length(mut self, length: BeatDuration) -> Self {
        self.length = Some(length);
        self
    }

    /// Places the audio through `map`, which counts from the clip's start.
    ///
    /// See the [type's example](ClipValue#examples).
    #[must_use]
    pub fn with_map(mut self, map: impl Into<ClipMap>) -> Self {
        self.map = Some(map.into());
        self
    }

    /// Sets how the clip reads between frames.
    ///
    /// See the [type's example](ClipValue#examples).
    #[must_use]
    pub fn with_interpolation(mut self, interpolation: ClipInterpolation) -> Self {
        self.interpolation = interpolation;
        self
    }

    /// Multiplies every frame by `gain`, a plain factor: 1 changes nothing and 0.5 halves the size.
    ///
    /// See the [type's example](ClipValue#examples).
    #[must_use]
    pub fn with_gain(mut self, gain: Gain) -> Self {
        self.gain = gain;
        self
    }

    /// Fades in from the clip's first frame.
    ///
    /// See the [type's example](ClipValue#examples).
    #[must_use]
    pub fn with_fade_in(mut self, fade: ClipFade) -> Self {
        self.fade_in = Some(fade);
        self
    }

    /// Fades out to the clip's end.
    ///
    /// The end is set by a [length](Self::with_length). A clip without one has no end to fade to,
    /// and [`set`](crate::ClipHandle::set) refuses it. See the
    /// [type's example](ClipValue#examples).
    #[must_use]
    pub fn with_fade_out(mut self, fade: ClipFade) -> Self {
        self.fade_out = Some(fade);
        self
    }

    /// Returns the gain.
    #[must_use]
    pub fn gain(&self) -> Gain {
        self.gain
    }

    /// Returns the fade-in, if any.
    #[must_use]
    pub fn fade_in(&self) -> Option<ClipFade> {
        self.fade_in
    }

    /// Returns the fade-out, if any.
    #[must_use]
    pub fn fade_out(&self) -> Option<ClipFade> {
        self.fade_out
    }

    /// Returns the layout the audio is read by.
    #[must_use]
    pub fn layout(&self) -> SampleLayout {
        self.layout
    }

    /// Returns the beat the clip starts on.
    #[must_use]
    pub fn start(&self) -> Beat {
        self.start
    }

    /// Returns the beats from the start to the end, or `None` for no end.
    #[must_use]
    pub fn length(&self) -> Option<BeatDuration> {
        self.length
    }

    /// Returns the time map, or `None` for the audio's own speed from the region's start.
    #[must_use]
    pub fn map(&self) -> Option<&ClipMap> {
        self.map.as_ref()
    }

    /// Returns how the clip reads between frames.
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
