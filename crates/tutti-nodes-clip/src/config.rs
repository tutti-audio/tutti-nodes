//! What a clip plays: its sound and where and how it plays it.

use core::fmt;
use std::sync::Arc;

use tutti_buffers::{AudioBuf, ChannelMap, Float, I24};
use tutti_dsp_sample::{Crossfade, Loop, LoopMode, SampleLayout, SamplePoint};
use tutti_nodes_stream::ClipSource;
use tutti_units::{Beat, BeatDuration, Gain, SampleRate, Samples};

use crate::gain_envelope::ClipFade;
use crate::reopening::StreamedSound;
use crate::streamed::StreamCapacity;
use crate::value::{ClipAudio, ClipInterpolation, ClipMap};

/// The sample types a clip plays in: `f32` and `f64`.
#[cfg(feature = "fft")]
pub trait ClipFloat:
    Float + SamplePoint<Self> + tutti_nodes_stream::rubato::Sample + tutti_dsp_stft::FftFloat
{
}

#[cfg(feature = "fft")]
impl<F> ClipFloat for F where
    F: Float + SamplePoint<F> + tutti_nodes_stream::rubato::Sample + tutti_dsp_stft::FftFloat
{
}

/// The sample types a clip plays in: `f32` and `f64`.
#[cfg(not(feature = "fft"))]
pub trait ClipFloat: Float + SamplePoint<Self> + tutti_nodes_stream::rubato::Sample {}

#[cfg(not(feature = "fft"))]
impl<F> ClipFloat for F where F: Float + SamplePoint<F> + tutti_nodes_stream::rubato::Sample {}

/// The audio of a clip: loaded in memory, or read from a source while the clip plays.
///
/// Make one [`From`] a loaded buffer, or with [`streamed`](Self::streamed). It is cheap to clone.
///
/// Two are equal if they are the same audio under the same [name](Self::with_name): the same
/// buffer, or clones of one streamed sound with the same [capacity](Self::with_capacity). So a
/// clone given another capacity or another name is another sound. A clip takes a new name of its
/// sound as it plays, without a fade, and needs no new node for it.
///
/// # Examples
///
/// ```
/// use tutti_nodes_clip::ClipSound;
/// use tutti_nodes_stream::MemorySource;
/// use tutti_buffers::AudioBuf;
/// use tutti_units::SampleRate;
/// use std::sync::Arc;
///
/// let audio = Arc::new(AudioBuf::<f32>::from_mono(SampleRate::HZ_48000, &[0.5; 480]));
/// let loaded = ClipSound::from(Arc::clone(&audio));
/// assert!(!loaded.is_streamed());
///
/// // Each clip that plays it opens its own source, such as a file reader.
/// let streamed = ClipSound::<f32>::streamed(move || {
///     Ok::<_, std::io::Error>(MemorySource::new(Arc::clone(&audio)))
/// })?;
/// assert!(streamed.is_streamed());
/// assert_eq!(streamed.frames().get(), 480);
/// # Ok::<(), std::io::Error>(())
/// ```
pub struct ClipSound<F: Float = f32> {
    pub(crate) kind: SoundKind<F>,
    name: Option<Arc<str>>,
}

pub(crate) enum SoundKind<F: Float> {
    Loaded(ClipAudio<F>),
    Streamed(Arc<StreamedSound<F>>, StreamCapacity),
}

impl<F: ClipFloat> ClipSound<F> {
    /// Creates a sound that is read from a source while it plays, such as a file too long to
    /// load.
    ///
    /// `open` opens the source. It is called here once, to learn the channels, the rate and the
    /// length, and again for every further clip that plays the sound, and after a failure for
    /// [`retry`](crate::ClipControls::retry). A source that can be cloned is given as
    /// `move || Ok(source.clone())`. Apart from the call made here, `open` runs on whatever thread
    /// runs the graph's work.
    ///
    /// The source may have another sample rate than the graph: the clip reads it through
    /// [`ResampledSource`](tutti_nodes_stream::ResampledSource).
    ///
    /// # Errors
    ///
    /// Returns the error of `open`. It may be any type that converts into a boxed error, a boxed
    /// error itself among them; a later failure to open has the same error inside its
    /// [`WorkError`](tutti_graph_node::WorkError), for `get_ref().downcast_ref()`.
    pub fn streamed<S, E>(
        open: impl Fn() -> Result<S, E> + Send + Sync + 'static,
    ) -> Result<Self, E>
    where
        S: ClipSource<F> + Send + 'static,
        S::Error: Send + Sync,
        E: Into<Box<dyn std::error::Error + Send + Sync>> + 'static,
    {
        Ok(Self {
            kind: SoundKind::Streamed(
                Arc::new(StreamedSound::new(open)?),
                StreamCapacity::default(),
            ),
            name: None,
        })
    }

    /// Sets how much of a streamed sound is kept in memory. A loaded one is not affected.
    #[must_use]
    pub fn with_capacity(mut self, capacity: StreamCapacity) -> Self {
        if let SoundKind::Streamed(_, kept) = &mut self.kind {
            *kept = capacity;
        }
        self
    }
}

impl<F: Float> ClipSound<F> {
    /// Sets what errors call the sound, such as the path of its file.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<Arc<str>>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Returns what was given to [`with_name`](Self::with_name).
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    pub(crate) fn shared_name(&self) -> Option<Arc<str>> {
        self.name.clone()
    }

    /// Returns the channels of the sound, which are those of the clip's output.
    #[must_use]
    pub fn channels(&self) -> ChannelMap {
        match &self.kind {
            SoundKind::Loaded(audio) => audio.channel_map(),
            SoundKind::Streamed(sound, _) => sound.spec.channels,
        }
    }

    /// Returns the sample rate of the sound as it is stored.
    #[must_use]
    pub fn sample_rate(&self) -> SampleRate {
        match &self.kind {
            SoundKind::Loaded(audio) => audio.sample_rate(),
            SoundKind::Streamed(sound, _) => sound.spec.sample_rate,
        }
    }

    /// Returns the length of the sound, in frames at [its own rate](Self::sample_rate).
    #[must_use]
    pub fn frames(&self) -> Samples {
        match &self.kind {
            SoundKind::Loaded(audio) => audio.frames(),
            SoundKind::Streamed(sound, _) => sound.frames,
        }
    }

    /// Returns the audio of a loaded sound, or `None` for a streamed one.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_clip::ClipSound;
    /// use tutti_buffers::AudioBuf;
    /// use tutti_units::SampleRate;
    ///
    /// let loaded = ClipSound::from(AudioBuf::<f32>::from_mono(SampleRate::HZ_48000, &[0.5; 480]));
    /// let audio = loaded.audio().expect("a loaded sound");
    /// assert_eq!(audio.frames().get(), 480);
    /// ```
    #[must_use]
    pub fn audio(&self) -> Option<&ClipAudio<F>> {
        match &self.kind {
            SoundKind::Loaded(audio) => Some(audio),
            SoundKind::Streamed(..) => None,
        }
    }

    /// Returns whether it is read from a source while it plays.
    #[must_use]
    pub fn is_streamed(&self) -> bool {
        matches!(self.kind, SoundKind::Streamed(..))
    }
}

impl<F: Float> Clone for ClipSound<F> {
    fn clone(&self) -> Self {
        let kind = match &self.kind {
            SoundKind::Loaded(audio) => SoundKind::Loaded(audio.clone()),
            SoundKind::Streamed(sound, capacity) => {
                SoundKind::Streamed(Arc::clone(sound), *capacity)
            }
        };
        Self {
            kind,
            name: self.name.clone(),
        }
    }
}

impl<F: Float> ClipSound<F> {
    /// Whether a clip hears no difference between the two, whatever they are called.
    pub(crate) fn is_same_audio(&self, other: &Self) -> bool {
        match (&self.kind, &other.kind) {
            (SoundKind::Loaded(a), SoundKind::Loaded(b)) => a.is_same_audio(b),
            (SoundKind::Streamed(a, c), SoundKind::Streamed(b, d)) => Arc::ptr_eq(a, b) && c == d,
            _ => false,
        }
    }
}

impl<F: Float> PartialEq for ClipSound<F> {
    fn eq(&self, other: &Self) -> bool {
        self.is_same_audio(other) && self.name == other.name
    }
}

impl<F: Float> fmt::Debug for ClipSound<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClipSound")
            .field("name", &self.name)
            .field("channels", &self.channels().channels())
            .field("frames", &self.frames())
            .field("sample_rate", &self.sample_rate())
            .field("is_streamed", &self.is_streamed())
            .finish()
    }
}

impl<F: Float> From<ClipAudio<F>> for ClipSound<F> {
    fn from(audio: ClipAudio<F>) -> Self {
        Self {
            kind: SoundKind::Loaded(audio),
            name: None,
        }
    }
}

macro_rules! from_buffer {
    ($sample:ty, $variant:ident) => {
        impl From<Arc<AudioBuf<$sample>>> for ClipSound<$sample> {
            fn from(audio: Arc<AudioBuf<$sample>>) -> Self {
                Self::from(ClipAudio::Float(audio))
            }
        }

        impl From<AudioBuf<$sample>> for ClipSound<$sample> {
            fn from(audio: AudioBuf<$sample>) -> Self {
                Self::from(Arc::new(audio))
            }
        }
    };
}
from_buffer!(f32, Float);
from_buffer!(f64, Float);

macro_rules! from_integers {
    ($sample:ty, $variant:ident) => {
        impl<F: Float> From<Arc<AudioBuf<$sample>>> for ClipSound<F> {
            fn from(audio: Arc<AudioBuf<$sample>>) -> Self {
                Self::from(ClipAudio::$variant(audio))
            }
        }

        impl<F: Float> From<AudioBuf<$sample>> for ClipSound<F> {
            fn from(audio: AudioBuf<$sample>) -> Self {
                Self::from(Arc::new(audio))
            }
        }
    };
}
from_integers!(i16, I16);
from_integers!(I24, I24);
from_integers!(i32, I32);

/// What a clip does with its pitch when it plays at another speed, and the settings that only
/// that way has.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum ClipPitch {
    /// The pitch goes with the speed, as on tape. The sound is read at another rate, with this
    /// interpolation.
    FollowsSpeed(ClipInterpolation),
    /// The pitch stays. The clip stretches its sound with a phase vocoder.
    #[cfg(feature = "fft")]
    Kept(crate::settings::VocoderSettings),
}

impl Default for ClipPitch {
    fn default() -> Self {
        Self::FollowsSpeed(ClipInterpolation::default())
    }
}

/// Where and how a [`Clip`](crate::Clip) plays its sound.
///
/// The sound itself is beside it: [`Clip::new`](crate::Clip::new) takes both, and
/// [`ClipControls::set`](crate::ClipControls::set) gives a playing clip another config over the
/// same sound, such as a trim of a take. Its [`layout`](Self::layout), [`cues`](Self::cues) and
/// fades are of one sound, so another sound comes with a config of its own, through
/// [`ClipControls::set_sound`](crate::ClipControls::set_sound).
///
/// With the `serde` feature it saves and loads. What [`Clip::new`](crate::Clip::new) refuses of a
/// config, it refuses of one that was read back.
///
/// # Gain and fades
///
/// Each frame is its sample times the [gain](Self::with_gain) times the
/// [fade-in](Self::with_fade_in) and the [fade-out](Self::with_fade_out) at its place from the
/// clip's start and end. So a seek, a loop and an export to a file give the same figures.
///
/// Fades that overlap multiply. Two clips with a linear fade-out and a linear fade-in over the
/// same frames add up to one.
///
/// # Examples
///
/// ```
/// use tutti_nodes_clip::ClipConfig;
/// use tutti_units::{Beat, BeatDuration, Gain};
///
/// let config = ClipConfig::new(Beat::new(4.0))
///     .with_length(BeatDuration::new(2.0))
///     .with_gain(Gain::new(0.5));
/// assert_eq!(config.start, Beat::new(4.0));
/// ```
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct ClipConfig {
    /// The beat at which the clip starts.
    pub start: Beat,
    /// How long the clip lasts, or `None` for as long as its sound does: without end for one whose
    /// [`layout`](Self::layout) loops it with no number of repeats.
    pub length: Option<BeatDuration>,
    /// Which part of the sound plays and how it loops, in frames of
    /// [the sound](ClipSound::frames). `None` is all of it once.
    pub layout: Option<SampleLayout>,
    /// The level.
    pub gain: Gain,
    /// The fade at the start.
    pub fade_in: Option<ClipFade>,
    /// The fade at the end, which needs a [`length`](Self::length).
    pub fade_out: Option<ClipFade>,
    /// Where in the sound each moment of the clip is, or `None` for the sound at its own speed.
    pub map: Option<ClipMap>,
    /// What happens to the pitch at another speed.
    pub pitch: ClipPitch,
    /// The beats that playback may jump to at any time, so that a streamed sound is kept loaded
    /// from each. A loaded sound needs none, and the loop's start and a queued jump are kept
    /// without them. No more than the sound's [capacity](StreamCapacity::cues) has room for.
    pub cues: Arc<[Beat]>,
}

impl ClipConfig {
    /// Creates a config that plays all of a sound once from `start`, at its own speed.
    #[must_use]
    pub fn new(start: Beat) -> Self {
        Self {
            start,
            length: None,
            layout: None,
            gain: Gain::UNITY,
            fade_in: None,
            fade_out: None,
            map: None,
            pitch: ClipPitch::default(),
            cues: Arc::default(),
        }
    }

    /// Takes from `to` each field in which it differs from `from`, and leaves the others as they
    /// are.
    pub(crate) fn apply_changes(&mut self, from: &Self, to: &Self) {
        // Every field by name, so that a new one does not compile until it is applied here.
        let Self {
            start,
            length,
            layout,
            gain,
            fade_in,
            fade_out,
            map,
            pitch,
            cues,
        } = to;
        if *start != from.start {
            self.start = *start;
        }
        if *length != from.length {
            self.length = *length;
        }
        if *layout != from.layout {
            self.layout = *layout;
        }
        if *gain != from.gain {
            self.gain = *gain;
        }
        if *fade_in != from.fade_in {
            self.fade_in = *fade_in;
        }
        if *fade_out != from.fade_out {
            self.fade_out = *fade_out;
        }
        if *map != from.map {
            self.map.clone_from(map);
        }
        if *pitch != from.pitch {
            self.pitch = *pitch;
        }
        if *cues != from.cues {
            self.cues = Arc::clone(cues);
        }
    }

    /// Sets [`length`](Self::length).
    #[must_use]
    pub fn with_length(mut self, length: BeatDuration) -> Self {
        self.length = Some(length);
        self
    }

    /// Sets [`layout`](Self::layout).
    ///
    /// A loop in it goes round until its repeats are done or the clip's [`length`](Self::length) is
    /// over. With neither it goes round without end.
    #[must_use]
    pub fn with_layout(mut self, layout: SampleLayout) -> Self {
        self.layout = Some(layout);
        self
    }

    /// Sets [`gain`](Self::gain).
    #[must_use]
    pub fn with_gain(mut self, gain: Gain) -> Self {
        self.gain = gain;
        self
    }

    /// Sets [`fade_in`](Self::fade_in).
    #[must_use]
    pub fn with_fade_in(mut self, fade: ClipFade) -> Self {
        self.fade_in = Some(fade);
        self
    }

    /// Sets [`fade_out`](Self::fade_out).
    #[must_use]
    pub fn with_fade_out(mut self, fade: ClipFade) -> Self {
        self.fade_out = Some(fade);
        self
    }

    /// Sets [`map`](Self::map).
    #[must_use]
    pub fn with_map(mut self, map: impl Into<ClipMap>) -> Self {
        self.map = Some(map.into());
        self
    }

    /// Sets [`pitch`](Self::pitch).
    #[must_use]
    pub fn with_pitch(mut self, pitch: ClipPitch) -> Self {
        self.pitch = pitch;
        self
    }

    /// Sets [`cues`](Self::cues).
    #[must_use]
    pub fn with_cues(mut self, cues: impl Into<Arc<[Beat]>>) -> Self {
        self.cues = cues.into();
        self
    }
}

/// `layout`, which counts frames at one rate, in the frames that the sound has when it is read at
/// another: `to` frames of `frames`.
pub(crate) fn rescale_layout(
    layout: SampleLayout,
    to: Samples,
) -> Result<SampleLayout, tutti_dsp_sample::LayoutError> {
    let from = layout.frames().get().max(1) as u128;
    let scale = |frame: Samples| {
        let scaled = (frame.get() as u128 * to.get() as u128 + from / 2) / from;
        Samples::new(usize::try_from(scaled).map_or(to.get(), |scaled| scaled.min(to.get())))
    };
    let region = layout.region();
    let loop_of = |looped: Loop| -> Loop {
        let span = looped.span();
        // A loop that rounding makes impossible keeps its old span, which the layout refuses
        // with its own error if it does not fit.
        let Ok(mut scaled) = Loop::new(scale(span.start)..scale(span.end)) else {
            return looped;
        };
        if let Some(crossfade) = looped.crossfade()
            && let Some(frames) =
                std::num::NonZeroUsize::new(scale(Samples::new(crossfade.frames.get())).get())
            && let Ok(faded) = scaled.with_crossfade(Crossfade {
                frames,
                ..crossfade
            })
        {
            scaled = faded;
        }
        if let Ok(typed) = scaled.with_type(looped.loop_type()) {
            scaled = typed;
        }
        match looped.repeats() {
            Some(repeats) => scaled.with_repeats(repeats),
            None => scaled,
        }
    };
    let loop_mode = match layout.loop_mode() {
        LoopMode::Continuous(looped) => LoopMode::Continuous(loop_of(looped)),
        LoopMode::UntilRelease(looped) => LoopMode::UntilRelease(loop_of(looped)),
        other => other,
    };
    SampleLayout::new(to)?
        .with_region(scale(region.start)..scale(region.end))?
        .with_loop(loop_mode)?
        .with_direction(layout.direction())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tutti_dsp_interpolation::Law;
    use tutti_units::Seconds;

    /// A config whose every field differs from that of `ClipConfig::new(Beat::ZERO)`.
    fn every_field() -> ClipConfig {
        let layout = SampleLayout::new(Samples::new(8)).unwrap();
        let map = tutti_timeline::TimeMap::<Seconds>::from_markers(
            [(Seconds::new(0.0), Seconds::new(0.5))],
            2.0.try_into().unwrap(),
        )
        .unwrap();
        let interpolation = ClipPitch::FollowsSpeed(ClipInterpolation::Sinc);
        ClipConfig::new(Beat::new(1.0))
            .with_length(BeatDuration::new(2.0))
            .with_layout(layout)
            .with_gain(Gain::new(0.5))
            .with_fade_in(ClipFade::new(Seconds::new(0.25), Law::Linear))
            .with_fade_out(ClipFade::new(Seconds::new(0.5), Law::Hold))
            .with_map(map)
            .with_pitch(interpolation)
            .with_cues([Beat::new(3.0)])
    }

    #[test]
    fn applying_changes_takes_the_fields_that_differ() {
        let from = ClipConfig::new(Beat::ZERO);
        let to = every_field();
        let mut config = from.clone();
        config.apply_changes(&from, &to);
        assert_eq!(config, to);

        // What `to` does not change stays.
        let mut config = to.clone();
        config.apply_changes(&from, &from);
        assert_eq!(config, to);
        let mut config = to.clone();
        config.apply_changes(&from, &from.clone().with_gain(Gain::new(0.25)));
        assert_eq!(config, to.clone().with_gain(Gain::new(0.25)));
    }
}
