//! [`StretchedClip`]: a clip whose pitch is kept at any speed, its handle and its value.

use crate::error::ClipError;
use crate::handle::{
    CheckedClipValue, ClipHandle, ClipReadings, Reading, Shared, StreamedClipHandle,
    StreamedClipReadings,
};
use crate::level::ClipFade;
use crate::material::Memory;
use crate::settings::VocoderSettings;
use crate::streamed::{ClipFeeder, StreamCapacity, StreamedClip};
#[cfg(feature = "serde")]
use crate::value::ValueForm;
use crate::value::{ClipAudio, ClipMap, ClipValue, Streamed};
use crate::vocoded::Vocoded;
use core::fmt;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_sample::{SampleLayout, SamplePoint};
use tutti_dsp_stft::{FftFloat, Transients};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor, RenderConfig};
use tutti_nodes_control::PublishedTransport;
use tutti_nodes_stream::ClipSource;
use tutti_rt_metrics::{Counter, counter};
use tutti_rt_seqlock::Generation;
use tutti_timeline::Locates;
use tutti_units::{Beat, BeatDuration, Gain, Losses};

/// The slowest and fastest a stretched clip reads, in source frames an output frame.
pub(crate) const SPEEDS: (f64, f64) = (0.25, 4.0);

/// How a stretched node of `settings` reads a value of `transients`.
fn reading(settings: &VocoderSettings, transients: Transients) -> Reading {
    Reading {
        speeds: SPEEDS,
        reach: Some(settings.reach(transients == Transients::Preserve)),
    }
}

/// What a stretched clip plays: a [`ClipValue`], and whether transients are kept.
///
/// *Transients* are the sharp attacks of drums and plucked notes. There is no interpolation to
/// choose, since the vocoder reads whole frames of the source.
///
/// Its time map reads a quarter of a frame to four frames for each output frame. The pitch is the
/// source's at any speed. To change the pitch, put a pitch shifter after the node.
///
/// # Examples
///
/// A clip at half speed, with transients read as any other sound:
///
/// ```
/// use std::sync::Arc;
/// use tutti_buffers::AudioBuf;
/// use tutti_dsp_sample::SampleLayout;
/// use tutti_dsp_stft::Transients;
/// use tutti_nodes_clip::tutti_timeline::{SecondsPerSecond, Segment, TimeMap};
/// use tutti_nodes_clip::{ClipAudio, StretchedClipValue};
/// use tutti_units::{Beat, BeatDuration, SampleRate, Seconds};
///
/// let take = Arc::new(AudioBuf::from_mono(SampleRate::HZ_48000, &[0.0f32; 48_000]));
/// let layout = SampleLayout::new(take.frames())?;
/// let half: TimeMap<Seconds> = TimeMap::new([Segment {
///     start: Seconds::new(0.0),
///     source: Seconds::new(0.0),
///     slope: SecondsPerSecond::new(0.5).unwrap(),
/// }])?;
/// let value: StretchedClipValue<f32> =
///     StretchedClipValue::new(ClipAudio::Float(take), layout, Beat::ZERO)
///         .with_length(BeatDuration::new(4.0))
///         .with_map(half)
///         .with_transients(Transients::Off);
/// assert_eq!(value.transients(), Transients::Off);
/// assert_eq!(value.clip().length(), Some(BeatDuration::new(4.0)));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct StretchedClipValue<F: Float, A = ClipAudio<F>> {
    pub(crate) clip: ClipValue<F, A>,
    pub(crate) transients: Transients,
}

impl<F: Float, A: Clone> Clone for StretchedClipValue<F, A>
where
    ClipValue<F, A>: Clone,
{
    fn clone(&self) -> Self {
        Self {
            clip: self.clip.clone(),
            transients: self.transients,
        }
    }
}

/// A value that a stretched clip can play, from [`StretchedClipHandle::check`] or
/// [`StretchedStreamedClipHandle::check`].
///
/// # Examples
///
/// See [`ClipHandle::check`].
#[derive(Debug)]
#[must_use = "a checked value does nothing until it is set"]
pub struct CheckedStretchedClipValue<F: Float, A = ClipAudio<F>> {
    value: StretchedClipValue<F, A>,
    checked: CheckedClipValue<F, A>,
}

impl<F: Float> StretchedClipValue<F> {
    /// Creates a value as [`ClipValue::new`] does, with transients kept.
    ///
    /// See the [type's example](StretchedClipValue#examples).
    #[must_use]
    pub fn new(audio: ClipAudio<F>, layout: SampleLayout, start: Beat) -> Self {
        Self::from(ClipValue::new(audio, layout, start))
    }
}

impl<F: Float> StretchedClipValue<F, Streamed> {
    /// Creates a value as [`ClipValue::streamed`] does, with transients kept.
    ///
    /// See [`ClipValue`](ClipValue#examples).
    #[must_use]
    pub fn streamed(layout: SampleLayout, start: Beat) -> Self {
        Self::from(ClipValue::streamed(layout, start))
    }
}

/// Keeps the pitch of a clip, and its transients. Its
/// [`ClipInterpolation`](crate::ClipInterpolation) has no effect.
///
/// # Examples
///
/// ```
/// use tutti_dsp_sample::SampleLayout;
/// use tutti_nodes_clip::{ClipValue, Streamed, StretchedClipValue};
/// use tutti_units::{Beat, Gain, Samples};
///
/// let layout = SampleLayout::new(Samples::new(48_000))?;
/// let clip = ClipValue::<f32, Streamed>::streamed(layout, Beat::ZERO).with_gain(Gain::new(0.5));
/// let stretched = StretchedClipValue::from(clip);
/// assert_eq!(stretched.clip().gain(), Gain::new(0.5));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
impl<F: Float, A> From<ClipValue<F, A>> for StretchedClipValue<F, A> {
    fn from(clip: ClipValue<F, A>) -> Self {
        Self {
            clip,
            transients: Transients::Preserve,
        }
    }
}

impl<F: Float, A> StretchedClipValue<F, A> {
    /// Sets the length, as [`ClipValue::with_length`] does.
    ///
    /// See the [type's example](StretchedClipValue#examples).
    #[must_use]
    pub fn with_length(mut self, length: BeatDuration) -> Self {
        self.clip = self.clip.with_length(length);
        self
    }

    /// Sets the time map, as [`ClipValue::with_map`] does.
    ///
    /// See the [type's example](StretchedClipValue#examples).
    #[must_use]
    pub fn with_map(mut self, map: impl Into<ClipMap>) -> Self {
        self.clip = self.clip.with_map(map);
        self
    }

    /// Sets the gain, as [`ClipValue::with_gain`] does.
    ///
    /// See [`ClipValue`](ClipValue#examples).
    #[must_use]
    pub fn with_gain(mut self, gain: Gain) -> Self {
        self.clip = self.clip.with_gain(gain);
        self
    }

    /// Sets the fade-in, as [`ClipValue::with_fade_in`] does.
    ///
    /// See [`ClipValue`](ClipValue#examples).
    #[must_use]
    pub fn with_fade_in(mut self, fade: ClipFade) -> Self {
        self.clip = self.clip.with_fade_in(fade);
        self
    }

    /// Sets the fade-out, as [`ClipValue::with_fade_out`] does.
    ///
    /// See [`ClipValue`](ClipValue#examples).
    #[must_use]
    pub fn with_fade_out(mut self, fade: ClipFade) -> Self {
        self.clip = self.clip.with_fade_out(fade);
        self
    }

    /// Sets whether transients are found and kept whole.
    ///
    /// [`Transients::Preserve`] is the default. Reading them as any other sound costs less and
    /// primes sooner. See the [type's example](StretchedClipValue#examples).
    #[must_use]
    pub fn with_transients(mut self, transients: Transients) -> Self {
        self.transients = transients;
        self
    }

    /// Returns whether transients are kept.
    #[must_use]
    pub fn transients(&self) -> Transients {
        self.transients
    }

    /// Returns everything but the transients.
    #[must_use]
    pub fn clip(&self) -> &ClipValue<F, A> {
        &self.clip
    }
}

/// A stretched streamed clip's value as it is saved.
#[cfg(feature = "serde")]
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename = "StretchedClipValue")]
struct StretchedForm {
    clip: ValueForm,
    transients: Transients,
}

#[cfg(feature = "serde")]
impl<F: Float> serde::Serialize for StretchedClipValue<F, Streamed> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        StretchedForm {
            clip: ValueForm::from(&self.clip),
            transients: self.transients,
        }
        .serialize(serializer)
    }
}

#[cfg(feature = "serde")]
impl<'de, F: Float> serde::Deserialize<'de> for StretchedClipValue<F, Streamed> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        StretchedForm::deserialize(deserializer).map(|form| Self {
            clip: ClipValue::from(form.clip),
            transients: form.transients,
        })
    }
}

/// The counts a vocoder's node writes and its handle reads.
#[derive(Clone)]
pub(crate) struct Counts {
    late: Counter<Losses>,
}

impl Counts {
    pub(crate) fn new() -> Self {
        // Each processor reopens the writers.
        let (_, late) = counter();
        Self { late }
    }

    /// The engine of a processor, unless one is alive already.
    pub(crate) fn engine<F: Float + FftFloat>(
        &self,
        config: &RenderConfig,
        channels: ChannelMap,
        settings: &VocoderSettings,
    ) -> Result<Vocoded<F>, PrepareError> {
        let Some(late) = self.late.reopen() else {
            return Err(PrepareError::failed(ClipError::InUse));
        };
        let channels = channels.channels();
        Ok(Vocoded::new(channels, settings, config.sample_rate(), late))
    }
}

/// A clip whose pitch stays the same when its speed changes.
///
/// It is audio in memory placed on the transport as a [`Clip`](crate::Clip) is, read through a
/// *phase vocoder* (which changes speed without pitch, by working on short pieces of the sound)
/// that keeps *transients*, the sharp attacks of drums, whole. It reads from a quarter to four
/// frames of audio for each frame of output (`tutti-dsp-stft`'s `PlacedVocoder`). Use a
/// [`Clip`](crate::Clip) where speed and pitch may move together: it costs much less.
///
/// # Examples
///
/// A clip that has to sound at once had no time to prime, so it is counted as a late priming:
///
/// ```
/// use std::sync::Arc;
/// use tutti_buffers::{AudioBuf, ChannelMap};
/// use tutti_dsp_sample::SampleLayout;
/// use tutti_dsp_stft::HopOffset;
/// use tutti_nodes_clip::tutti_timeline::{Playback, Transport};
/// use tutti_nodes_clip::{
///     ClipAudio, TransportPublisher, StretchedClip, StretchedClipValue, VocoderSettings,
/// };
/// use tutti_tempo::TempoMap;
/// use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
/// # use tutti_graph_node::testing::NodeRig;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
///
/// let config = RenderConfig::default();
/// let transport = Transport::new(
///     TempoMap::constant(Bpm::new(120.0).unwrap()),
///     Default::default(),
///     SampleRate::HZ_48000,
///     Samples::new(512),
/// )
/// .with_playback(Playback::Playing { since: Frame::ZERO, from: Beat::ZERO })?;
/// let transport = TransportPublisher::new(transport);
///
/// let settings = VocoderSettings::new(HopOffset::spread(0));
/// let (mut clip, mut handle) =
///     StretchedClip::<f32>::new(&config, ChannelMap::MONO, &transport, settings);
/// let take = Arc::new(AudioBuf::from_mono(SampleRate::HZ_48000, &[0.5f32; 48_000]));
/// let layout = SampleLayout::new(take.frames())?;
/// handle.set(StretchedClipValue::new(ClipAudio::Float(take), layout, Beat::ZERO))?;
///
/// let mut rig = NodeRig::prepare(&mut clip, config)?;
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), start)?;
/// assert_eq!(handle.readings.late_primings.get().lost, 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// Put a clip in the graph [`lead`](VocoderSettings::lead) frames before it sounds, and it is
/// primed in time.
///
/// # Ports and latency
///
/// Its ports, its gain and fades and [`CLIP_FADE`](crate::CLIP_FADE) are as a
/// [`Clip`](crate::Clip)'s. `CLIP_FADE` is put on the vocoder's output, which is never left to ring
/// out. The node has no latency. Until a value is set it is silent.
///
/// # Priming
///
/// Before the first frame it sounds, the node reads ahead for transients and runs the vocoder
/// frames that lie over that first one, so that it is as whole as any. It does that a step each
/// time the graph passes a hop edge of its own ([`VocoderSettings`]), from the moment it knows
/// where the clip next sounds: stopped, from the transport's beat; rolling, ahead of the clip's
/// start or of a loop's wrap into it. A clip has to be in the graph
/// [`lead`](VocoderSettings::lead) frames before it sounds, or it is bridged.
///
/// # Bridged starts
///
/// Where a clip has to sound and its vocoder is not primed for it, no block primes it: after a
/// seek of a rolling transport [not known far enough ahead](#jumps-while-it-sounds), a change of
/// the graph's latency, a
/// [`set`](StretchedClipHandle::set) of other audio or another layout while it sounds, and for a
/// clip that came too late. The source itself is played at unit step from where the position is,
/// at its own pitch and with every attack whole, while the vocoder primes for a frame a few hops
/// on; there the two are crossfaded onto the position, linearly with gains summing to 1, over
/// [`CLIP_FADE`](crate::CLIP_FADE). So a bridged start has no stretch in it: at the default
/// window and hop the bridge is 768 frames, 16 ms at 48 kHz, after which a clip at speed 2 has
/// skipped 16 ms of its source, one at speed 4 48 ms, and one at speed 0.5 plays 8 ms of it a
/// second time. At speed 1 it is heard as a plain clip. Each counts as a
/// [late priming](StretchedClipReadings::late_primings). Another seek before the bridge ends
/// places the source at its target at once, so a dragged playhead is heard as the source in pieces
/// at its own pitch. A clip that starts inside a bridge starts on its own first sample.
///
/// A clip whose pages are not in after a seek is silent, its frames counted as missing, and is
/// bridged from the first frame whose pages are in, at the position of that frame.
/// A queued seek primed for in time avoids the bridge.
///
/// This is this crate's design, not a published method: a time stretcher in real time leaves the
/// frames before its first output to its caller.
///
/// # Jumps while it sounds
///
/// A clip has a second vocoder for the jumps of the position that are known ahead: a queued seek
/// ([`At`](tutti_timeline::At) a frame, a beat or a line), a loop's wrap and a jump of the time
/// map. It is primed for the place jumped to while the first sounds, and the two are crossfaded
/// on the frame of the jump as [`Clip`](crate::Clip) splices it: no bridge, and no attack lost.
/// Priming takes [`lead`](VocoderSettings::lead) frames of blocks, so a jump known later than
/// that, as a seek for the next block, or one that follows another sooner, as jumps of a map
/// closer than the lead, is bridged as above. Where playback wraps sooner than a priming takes,
/// as in a loop shorter than the lead, the bridge goes on: the source plays at unit step, not
/// stretched, until playback is out of it.
///
/// A jump of the time map is a segment that does not start where the one before it ended in the
/// source. A warp marker that only changes the speed is no jump: it is stretched through, with no
/// second vocoder and no bridge, however close the markers are.
///
/// The second vocoder has buffers of its own from the start, whether or not a jump ever comes, and
/// works only while it primes: a clip that primes for a jump costs about two while it does.
///
/// A locate then a roll is primed before it sounds, and has no bridge.
///
/// # Changes that move what is read
///
/// A change under the playhead may move the place in the source that is read now: a
/// [`set`](StretchedClipHandle::set) that moves the clip or changes its map, or a tempo map that
/// moves it. A new tempo from the playhead on, or from further ahead, moves nothing: the clip goes
/// on at the new speed, with no jump. A change of the tempo before the playhead moves a clip
/// whose map is in seconds, or that has no map: its place in the source is its speed times the
/// seconds from its start, so at 120 BPM and 48 kHz a change of `d` beats a minute to the tempo of
/// the `b` beats played moves it by about `200 * speed * b * d` source frames. It moves nothing of
/// a clip whose map is in beats, which is what to use where the tempo is played with.
///
/// The vocoder follows where its next frame, a hop on, is then between a hop behind the last one
/// and a window ahead of it, counting all that changes have moved since that one. A frame that
/// would have to go back is taken where the last one was, until the path is past it. While a drag
/// is followed, what is heard is behind it by about what it moves in a window.
///
/// Any other change is bridged, and a tempo dragged with such a change at every block is heard as
/// the source for all of the drag, at its own pitch and level and not stretched. The source read
/// is not placed on the path again at each change. It reads on from where it was placed for a
/// bridge's length, or until the path is further from it than a bridge's length covers at the
/// path's speed, or a bridge's length at speeds under 1: so it lags or leads the position by no
/// more than 768 source frames at speeds up to 1, and 3 072 at speed 4, at the default window and
/// hop. A seek, a loop's wrap, a jump of the time map, a clip moved and other audio place it at
/// once. Within two bridges' lengths of the drag's end the clip is stretched again. At speeds
/// near four a hop of the path is nearly a window, and a small drag forward is bridged.
///
/// # Locate
///
/// As [`Clip`](crate::Clip), with [`StretchedClipHandle::prepared`] answering once the vocoder is
/// primed for the stopped beat, which takes [`lead`](VocoderSettings::lead) frames of blocks.
pub struct StretchedClip<F: Float> {
    shared: Shared<F, ClipAudio<F>>,
    settings: VocoderSettings,
    counts: Counts,
}

impl<F: Float> fmt::Debug for StretchedClip<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StretchedClip")
            .field("rate", &self.shared.rate)
            .field("channels", &self.shared.channels)
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

impl<F: Float> StretchedClip<F> {
    /// Creates a stretched clip node and its handle.
    ///
    /// The node has an output of `channels`, is for a graph at the rate of `config`, and follows
    /// the transport published through `transport`. See the
    /// [type's example](StretchedClip#examples).
    #[must_use]
    pub fn new(
        config: &RenderConfig,
        channels: ChannelMap,
        transport: impl Into<PublishedTransport>,
        settings: VocoderSettings,
    ) -> (Self, StretchedClipHandle<F>) {
        let (shared, handle) = ClipHandle::pair(config, channels, transport);
        let counts = Counts::new();
        let node = Self {
            shared,
            settings,
            counts: counts.clone(),
        };
        let ClipReadings {
            out_of_range,
            other_rate,
        } = handle.readings.clone();
        let handle = StretchedClipHandle {
            readings: StretchedClipReadings {
                out_of_range,
                other_rate,
                late_primings: counts.late,
            },
            handle,
            settings,
            current: None,
        };
        (node, handle)
    }
}

impl<F: Float + SamplePoint<F> + FftFloat> Node<F> for StretchedClip<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let engine = self
            .counts
            .engine(cx.config(), self.shared.channels, &self.settings)?;
        self.shared.prepare(cx, engine, |_| Ok(Memory))
    }
}

/// Counts of a [`StretchedClip`] node, from when it was made. A clone reads the same counts.
#[derive(Clone, Debug)]
pub struct StretchedClipReadings {
    /// The frames left silent because a tempo change took a segment of a beat map out of the
    /// speeds a clip reads at, or under 64 output frames.
    pub out_of_range: Counter<Losses>,
    /// The frames left silent while a transport of another rate than the session's played.
    pub other_rate: Counter<Losses>,
    /// The [bridged starts](StretchedClip#bridged-starts): the clip had to sound where its
    /// vocoder was not primed, and played its source at unit step until it was. It counts
    /// bridges, not what an app did: a dragged playhead counts one for each seek, a tempo dragged
    /// under a bridge counts no more than that bridge, and a bridge whose pages are late is still
    /// one. A queued seek or a wrap primed for in time counts nothing.
    pub late_primings: Counter<Losses>,
}

/// Sets what a [`StretchedClip`] node plays, as [`ClipHandle`] does for a clip.
pub struct StretchedClipHandle<F: Float> {
    /// What the app reads of the node.
    pub readings: StretchedClipReadings,
    handle: ClipHandle<F>,
    settings: VocoderSettings,
    current: Option<StretchedClipValue<F>>,
}

impl<F: Float> fmt::Debug for StretchedClipHandle<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.handle.fmt(f)
    }
}

impl<F: Float> StretchedClipHandle<F> {
    /// Sets what the node plays, as [`ClipHandle::set`] does.
    ///
    /// # Errors
    ///
    /// Returns [`ClipError`] as [`ClipHandle::set`] does, and [`ClipError::Speed`] for a segment of
    /// the time map that reads under a quarter of a frame or over four for each output frame. A
    /// tempo change that takes a beat map out of that range leaves its frames silent and counted in
    /// [`out_of_range`](StretchedClipReadings::out_of_range).
    ///
    /// # Examples
    ///
    /// See the [type's example](StretchedClip#examples).
    pub fn set(&mut self, value: StretchedClipValue<F>) -> Result<Generation, ClipError> {
        let value = self.check(value)?;
        Ok(self.set_checked(value))
    }

    /// Checks `value` as [`set`](Self::set) does, and changes nothing yet, as [`ClipHandle::check`]
    /// does.
    ///
    /// # Errors
    ///
    /// Returns [`ClipError`] as [`set`](Self::set) does.
    ///
    /// # Examples
    ///
    /// See [`ClipHandle::check`].
    pub fn check(
        &self,
        value: StretchedClipValue<F>,
    ) -> Result<CheckedStretchedClipValue<F>, ClipError> {
        let reading = reading(&self.settings, value.transients);
        let checked = self.handle.check_read(value.clip.clone(), reading)?;
        Ok(CheckedStretchedClipValue { value, checked })
    }

    /// Sets a value from [`check`](Self::check), as [`ClipHandle::set_checked`] does.
    ///
    /// # Panics
    ///
    /// If the value was checked by the handle of another node, and this one cannot play it as it
    /// is: the channels, the sample rate, or the window or hop of the vocoder differ.
    #[track_caller]
    pub fn set_checked(&mut self, value: CheckedStretchedClipValue<F>) -> Generation {
        let CheckedStretchedClipValue { value, checked } = value;
        assert!(
            checked.reach() == reading(&self.settings, value.transients).reach,
            "the value was checked for a clip with other settings of the vocoder"
        );
        let generation = self.handle.set_checked(checked);
        self.current = Some(value);
        generation
    }

    /// Creates another stretched clip node with the value set here now, under `transport`.
    ///
    /// A later [`set`](Self::set) on either handle does not reach the other.
    ///
    /// # Errors
    ///
    /// Returns [`ClipError`] as [`set`](Self::set) does for the value under `config` and
    /// `transport`.
    ///
    /// # Examples
    ///
    /// See [`ClipHandle::fork`], which this is the stretched twin of.
    pub fn fork(
        &self,
        config: &RenderConfig,
        transport: impl Into<PublishedTransport>,
        settings: VocoderSettings,
    ) -> Result<(StretchedClip<F>, Self), ClipError> {
        let channels = self.handle.channels();
        let (node, mut handle) = StretchedClip::new(config, channels, transport, settings);
        if let Some(value) = &self.current {
            handle.set(value.clone())?;
        }
        Ok((node, handle))
    }

    /// Returns the settings the node was built with.
    #[must_use]
    pub fn settings(&self) -> VocoderSettings {
        self.settings
    }

    /// Returns the generation of the value the node last played, as [`ClipHandle::applied`] does.
    #[must_use]
    pub fn applied(&self) -> Generation {
        self.handle.applied()
    }

    /// Returns the locate count the node is ready for, as [`ClipHandle::prepared`] does.
    ///
    /// The vocoder also has to be primed for the stopped beat, which takes
    /// [`lead`](VocoderSettings::lead) frames of blocks at the most.
    #[must_use]
    pub fn prepared(&self) -> Option<Locates> {
        self.handle.prepared()
    }
}

/// What [`StretchedStreamedClip::new`] and [`StretchedStreamedClipHandle::fork`] return, as
/// [`StreamedParts`](crate::StreamedParts) is.
pub type StretchedStreamedParts<F, T> = (
    StretchedStreamedClip<F>,
    StretchedStreamedClipHandle<F>,
    ClipFeeder<F, T>,
);

/// A clip of a file too long for memory, whose pitch stays the same when its speed changes.
///
/// It is a [`StreamedClip`] read through the vocoder of a [`StretchedClip`]. With its pages in, it
/// renders what a [`StretchedClip`] of the same audio renders.
///
/// Its pages, its feeder, its cues and what it counts as missing are a [`StreamedClip`]'s. Its
/// priming, its jumps and its speeds are a [`StretchedClip`]'s.
///
/// # Examples
///
/// See [`new`](Self::new), and [`StreamedClip`](crate::StreamedClip#examples) for the loading.
///
/// # Memory
///
/// The vocoder reads about the clip's path, and the transient detector ahead of it: some 6 000
/// source frames behind and 9 000 ahead at a speed of four with the default window. So the node
/// keeps that much more of the source loaded than a [`StreamedClip`] of the same
/// [`StreamCapacity`] does.
///
/// A stereo clip in `f32` with the default capacity takes about 0.8 MiB at speed 1, pages
/// included, against 0.55 MiB for a [`StreamedClip`]. At a speed of 4 it is 1.9 against 1.7 MiB.
///
/// A frame plays only where the pages of the windows over it are in. A priming spread over blocks
/// waits for its pages. One that is due goes on, and a transient in a page that is not in is
/// missed.
///
/// The feeder plans at least a priming ahead, whatever the lookahead of the capacity.
pub struct StretchedStreamedClip<F: Float> {
    node: StreamedClip<F>,
    settings: VocoderSettings,
    counts: Counts,
}

impl<F: Float> fmt::Debug for StretchedStreamedClip<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (rate, channels) = self.node.shape();
        f.debug_struct("StretchedStreamedClip")
            .field("rate", &rate)
            .field("channels", &channels)
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

impl<F: Float> StretchedStreamedClip<F> {
    /// Creates a stretched streamed clip node, its handle and its feeder.
    ///
    /// It is as [`StreamedClip::new`](crate::StreamedClip::new), with the vocoder of `settings`.
    ///
    /// # Errors
    ///
    /// Returns [`ClipError`] as [`StreamedClip::new`](crate::StreamedClip::new) does.
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_graph_node::RenderConfig;
    /// # use tutti_nodes_clip::tutti_nodes_stream::MemorySource;
    /// # use tutti_nodes_clip::tutti_timeline::Transport;
    /// use tutti_buffers::ChannelMap;
    /// use tutti_dsp_stft::HopOffset;
    /// use tutti_nodes_clip::{
    ///     ClipError, TransportPublisher, StreamCapacity, StretchedStreamedClip, StretchedStreamedParts,
    ///     VocoderSettings,
    /// };
    ///
    /// fn make(
    ///     transport: &TransportPublisher,
    ///     source: MemorySource,
    /// ) -> Result<StretchedStreamedParts<f32, MemorySource>, ClipError> {
    ///     StretchedStreamedClip::new(
    ///         &RenderConfig::default(),
    ///         ChannelMap::MONO,
    ///         transport,
    ///         source,
    ///         VocoderSettings::new(HopOffset::spread(0)),
    ///         StreamCapacity::default(),
    ///     )
    /// }
    /// ```
    pub fn new<T: ClipSource<F>>(
        config: &RenderConfig,
        channels: ChannelMap,
        transport: impl Into<PublishedTransport>,
        source: T,
        settings: VocoderSettings,
        capacity: StreamCapacity,
    ) -> Result<StretchedStreamedParts<F, T>, ClipError> {
        // The room is for a value that keeps its transients, which reads the most.
        let reach = Some(settings.reach(true));
        let (node, handle, feeder) =
            StreamedClip::reading(config, channels, transport, source, capacity, reach)?;
        let counts = Counts::new();
        let node = Self {
            node,
            settings,
            counts: counts.clone(),
        };
        let StreamedClipReadings {
            out_of_range,
            other_rate,
            missing,
        } = handle.readings.clone();
        let handle = StretchedStreamedClipHandle {
            readings: StretchedStreamedClipReadings {
                out_of_range,
                other_rate,
                missing,
                late_primings: counts.late,
            },
            handle,
            settings,
            current: None,
        };
        Ok((node, handle, feeder))
    }
}

impl<F: Float + SamplePoint<F> + FftFloat> Node<F> for StretchedStreamedClip<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let (_, channels) = self.node.shape();
        let engine = self.counts.engine(cx.config(), channels, &self.settings)?;
        self.node.prepare_with(cx, engine)
    }
}

/// Counts of a [`StretchedStreamedClip`] node, from when it was made. A clone reads the same
/// counts.
#[derive(Clone, Debug)]
pub struct StretchedStreamedClipReadings {
    /// The frames left silent because a tempo change took a segment of a beat map out of the
    /// speeds a clip reads at, or under 64 output frames.
    pub out_of_range: Counter<Losses>,
    /// The frames left silent while a transport of another rate than the session's played.
    pub other_rate: Counter<Losses>,
    /// The frames left silent because their pages were not in: a seek to where nothing was
    /// loaded, a source too slow, or one that failed.
    pub missing: Counter<Losses>,
    /// The [bridged starts](StretchedClip#bridged-starts): the clip had to sound where its
    /// vocoder was not primed, and played its source at unit step until it was. It counts
    /// bridges, not what an app did: a dragged playhead counts one for each seek, a tempo dragged
    /// under a bridge counts no more than that bridge, and a bridge whose pages are late is still
    /// one. A queued seek or a wrap primed for in time counts nothing.
    pub late_primings: Counter<Losses>,
}

/// Sets what a [`StretchedStreamedClip`] node plays.
///
/// It is as [`StreamedClipHandle`] and [`StretchedClipHandle`].
pub struct StretchedStreamedClipHandle<F: Float> {
    /// What the app reads of the node.
    pub readings: StretchedStreamedClipReadings,
    handle: StreamedClipHandle<F>,
    settings: VocoderSettings,
    current: Option<StretchedClipValue<F, Streamed>>,
}

impl<F: Float> fmt::Debug for StretchedStreamedClipHandle<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.handle.fmt(f)
    }
}

impl<F: Float> StretchedStreamedClipHandle<F> {
    /// Sets what the node plays, as [`StretchedClipHandle::set`] does, for the source's audio.
    ///
    /// # Errors
    ///
    /// Returns [`ClipError`] as [`StreamedClipHandle::set`] and [`StretchedClipHandle::set`] do.
    ///
    /// # Examples
    ///
    /// See [`StreamedClip`](crate::StreamedClip#examples).
    pub fn set(&mut self, value: StretchedClipValue<F, Streamed>) -> Result<Generation, ClipError> {
        let value = self.check(value)?;
        Ok(self.set_checked(value))
    }

    /// Checks `value` as [`set`](Self::set) does, and changes nothing yet, as
    /// [`StreamedClipHandle::check`] does.
    ///
    /// # Errors
    ///
    /// Returns [`ClipError`] as [`set`](Self::set) does.
    ///
    /// # Examples
    ///
    /// See [`ClipHandle::check`].
    pub fn check(
        &self,
        value: StretchedClipValue<F, Streamed>,
    ) -> Result<CheckedStretchedClipValue<F, Streamed>, ClipError> {
        let reading = reading(&self.settings, value.transients);
        let checked = self.handle.check_read(value.clip.clone(), reading)?;
        Ok(CheckedStretchedClipValue { value, checked })
    }

    /// Sets a value from [`check`](Self::check), as [`StreamedClipHandle::set_checked`] does.
    ///
    /// # Panics
    ///
    /// If the value was checked by the handle of another node, and this one cannot play it as it
    /// is: the channels, the sample rate, the length of the source, or the window or hop of the
    /// vocoder differ, or the value is too fast for its [`StreamCapacity`].
    #[track_caller]
    pub fn set_checked(&mut self, value: CheckedStretchedClipValue<F, Streamed>) -> Generation {
        let CheckedStretchedClipValue { value, checked } = value;
        assert!(
            checked.reach() == reading(&self.settings, value.transients).reach,
            "the value was checked for a clip with other settings of the vocoder"
        );
        let generation = self.handle.set_checked(checked);
        self.current = Some(value);
        generation
    }

    /// Replaces the list of cues, as [`StreamedClipHandle::set_cues`] does.
    ///
    /// # Errors
    ///
    /// Returns [`ClipError`] as [`StreamedClipHandle::set_cues`] does.
    ///
    /// # Examples
    ///
    /// See [`ClipFeeder`](crate::ClipFeeder#examples).
    pub fn set_cues(&mut self, cues: &[Beat]) -> Result<Generation, ClipError> {
        self.handle.set_cues(cues)
    }

    /// Creates another stretched streamed clip node with the value set here now, over `source`.
    ///
    /// It returns a node, its handle and its feeder, with the capacity of this one and no cues, for
    /// a render of its own under `transport`.
    ///
    /// # Errors
    ///
    /// Returns [`ClipError`] as [`StretchedStreamedClip::new`] and [`set`](Self::set) do, and if
    /// `source` has another length than this one's.
    ///
    /// # Examples
    ///
    /// See [`StreamedClipHandle::fork`], which this is the stretched twin of.
    pub fn fork<T: ClipSource<F>>(
        &self,
        config: &RenderConfig,
        transport: impl Into<PublishedTransport>,
        source: T,
        settings: VocoderSettings,
    ) -> Result<StretchedStreamedParts<F, T>, ClipError>
    where
        F: SamplePoint<F>,
    {
        let (frames, capacity) = self.handle.built();
        if source.frames() != frames {
            return Err(ClipError::OtherSource {
                frames: source.frames(),
                expected: frames,
            });
        }
        let channels = self.handle.channels();
        let (node, mut handle, feeder) =
            StretchedStreamedClip::new(config, channels, transport, source, settings, capacity)?;
        if let Some(value) = &self.current {
            handle.set(value.clone())?;
        }
        Ok((node, handle, feeder))
    }

    /// Returns the settings the node was built with.
    #[must_use]
    pub fn settings(&self) -> VocoderSettings {
        self.settings
    }

    /// Returns the generation of the value the node last played, as [`StreamedClipHandle::applied`]
    /// does.
    #[must_use]
    pub fn applied(&self) -> Generation {
        self.handle.applied()
    }

    /// Returns the locate count the node is ready for, as [`StreamedClipHandle::prepared`] does.
    ///
    /// The vocoder also has to be primed for the stopped beat.
    #[must_use]
    pub fn prepared(&self) -> Option<Locates> {
        self.handle.prepared()
    }
}
