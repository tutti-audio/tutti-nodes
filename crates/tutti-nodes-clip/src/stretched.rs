//! [`StretchedClip`]: a clip whose pitch is kept at any speed, its handle and its value.

use crate::error::ClipError;
use crate::handle::{
    ClipHandle, ClipReadings, Reading, Shared, StreamedClipHandle, StreamedClipReadings,
};
use crate::level::ClipFade;
use crate::material::Memory;
use crate::settings::VocoderSettings;
use crate::streamed::{ClipFeeder, StreamCapacity, StreamedClip};
#[cfg(feature = "serde")]
use crate::value::ValueForm;
use crate::value::{ClipAudio, ClipMap, ClipValue, Streamed};
use crate::vocoded::Vocoded;
use arc_lend::Publisher;
use core::fmt;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_sample::{SampleLayout, SamplePoint};
use tutti_dsp_stft::{FftFloat, Transients};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor, RenderConfig};
use tutti_nodes_stream::ClipSource;
use tutti_rt_metrics::{Counter, counter};
use tutti_rt_seqlock::Generation;
use tutti_timeline::{Locates, Transport};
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

/// What a stretched clip plays: a [`ClipValue`] with whether transients are kept. It has no
/// interpolation, since the vocoder reads whole frames of the source.
///
/// Its time map reads a quarter of a frame to four frames an output frame. The pitch is the
/// source's at any speed; to transpose, put a pitch shifter after the node.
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

impl<F: Float> StretchedClipValue<F> {
    /// As [`ClipValue::new`], with transients kept.
    #[must_use]
    pub fn new(audio: ClipAudio<F>, layout: SampleLayout, start: Beat) -> Self {
        Self::of(ClipValue::new(audio, layout, start))
    }
}

impl<F: Float> StretchedClipValue<F, Streamed> {
    /// As [`ClipValue::streamed`], with transients kept.
    #[must_use]
    pub fn streamed(layout: SampleLayout, start: Beat) -> Self {
        Self::of(ClipValue::streamed(layout, start))
    }
}

impl<F: Float, A> StretchedClipValue<F, A> {
    fn of(clip: ClipValue<F, A>) -> Self {
        Self {
            clip,
            transients: Transients::Preserve,
        }
    }

    /// As [`ClipValue::with_length`].
    #[must_use]
    pub fn with_length(mut self, length: BeatDuration) -> Self {
        self.clip = self.clip.with_length(length);
        self
    }

    /// As [`ClipValue::with_map`].
    #[must_use]
    pub fn with_map(mut self, map: impl Into<ClipMap>) -> Self {
        self.clip = self.clip.with_map(map);
        self
    }

    /// As [`ClipValue::with_gain`].
    #[must_use]
    pub fn with_gain(mut self, gain: Gain) -> Self {
        self.clip = self.clip.with_gain(gain);
        self
    }

    /// As [`ClipValue::with_fade_in`].
    #[must_use]
    pub fn with_fade_in(mut self, fade: ClipFade) -> Self {
        self.clip = self.clip.with_fade_in(fade);
        self
    }

    /// As [`ClipValue::with_fade_out`].
    #[must_use]
    pub fn with_fade_out(mut self, fade: ClipFade) -> Self {
        self.clip = self.clip.with_fade_out(fade);
        self
    }

    /// Whether transients are found and kept whole ([`Transients::Preserve`], the default), or
    /// read as any other sound, which costs less and primes sooner.
    #[must_use]
    pub fn with_transients(mut self, transients: Transients) -> Self {
        self.transients = transients;
        self
    }

    /// Whether transients are kept.
    #[must_use]
    pub fn transients(&self) -> Transients {
        self.transients
    }

    /// The placement: everything but the transients.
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

/// A [`Clip`](crate::Clip) whose pitch is kept: audio in memory placed on the transport, read at
/// the speed its time map gives through a phase vocoder that keeps transients whole
/// (`tutti-dsp-stft`'s `PlacedVocoder`).
///
/// Its [`StretchedClipHandle`] sets what it plays, a [`StretchedClipValue`]. Until a value is set
/// it is silent. What it plays, its ports, its gain and fades and [`CLIP_FADE`](crate::CLIP_FADE)
/// are as a [`Clip`](crate::Clip)'s; `CLIP_FADE` is put on the vocoder's output, which is never
/// left to ring out. It has no latency.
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
/// would have to go back is taken where the last one was, until the path is past it. While a drag is
/// followed, what is heard is behind it by about what it moves in a window.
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
    /// A stretched clip node with an output of `channels`, for a graph at the rate of `config`,
    /// that follows the transport published through `transport`, and its handle.
    #[must_use]
    pub fn new(
        config: &RenderConfig,
        channels: ChannelMap,
        transport: &Publisher<Transport>,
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

/// What an app reads of a [`StretchedClip`] node, each count from when the node was made. A clone
/// reads the same counts.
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

/// The control side of a [`StretchedClip`] node.
///
/// As [`ClipHandle`].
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
    /// As [`ClipHandle::set`].
    ///
    /// # Errors
    ///
    /// [`ClipError`] as [`ClipHandle::set`] gives it, and [`ClipError::Speed`] for a segment of
    /// the map that reads under a quarter of a frame or over four an output frame. A tempo change
    /// that takes a beat map out of that leaves its frames silent and counted in
    /// [`out_of_range`](StretchedClipReadings::out_of_range).
    pub fn set(&mut self, value: StretchedClipValue<F>) -> Result<Generation, ClipError> {
        let reading = reading(&self.settings, value.transients);
        let generation = self.handle.set_read(value.clip.clone(), reading)?;
        self.current = Some(value);
        Ok(generation)
    }

    /// Another stretched clip node with the value set here now, for a render of its own under
    /// `transport`. A later [`set`](Self::set) on either handle does not reach the other.
    ///
    /// # Errors
    ///
    /// [`ClipError`] as [`set`](Self::set) gives it for the value under `config` and `transport`.
    pub fn fork(
        &self,
        config: &RenderConfig,
        transport: &Publisher<Transport>,
        settings: VocoderSettings,
    ) -> Result<(StretchedClip<F>, Self), ClipError> {
        let channels = self.handle.channels();
        let (node, mut handle) = StretchedClip::new(config, channels, transport, settings);
        if let Some(value) = &self.current {
            handle.set(value.clone())?;
        }
        Ok((node, handle))
    }

    /// The settings the node was built with.
    #[must_use]
    pub fn settings(&self) -> VocoderSettings {
        self.settings
    }

    /// As [`ClipHandle::applied`].
    #[must_use]
    pub fn applied(&self) -> Generation {
        self.handle.applied()
    }

    /// As [`ClipHandle::prepared`], with the vocoder primed for the stopped beat: from the blocks
    /// that take its paced priming, [`lead`](VocoderSettings::lead) frames at the most.
    #[must_use]
    pub fn prepared(&self) -> Option<Locates> {
        self.handle.prepared()
    }
}

/// What [`StretchedStreamedClip::new`] and [`StretchedStreamedClipHandle::fork`] give, as
/// [`StreamedParts`](crate::StreamedParts).
pub type StretchedStreamedParts<F, T> = (
    StretchedStreamedClip<F>,
    StretchedStreamedClipHandle<F>,
    ClipFeeder<F, T>,
);

/// A [`StreamedClip`] whose pitch is kept, as a [`StretchedClip`]'s is: a
/// clip of a source too long to keep in memory, read through the same vocoder, so that with its
/// pages in it renders what a [`StretchedClip`] of the same audio renders.
///
/// Its pages, its feeder, its cues and what it counts as missing are a
/// [`StreamedClip`]'s; its priming, its jumps and its speeds a
/// [`StretchedClip`]'s. The vocoder reads about the clip's path and the transient detector ahead
/// of it, some 6 000 source frames behind and 9 000 ahead at a speed of four with the default
/// window, so the node holds that much more of the source than a
/// [`StreamedClip`] of the same [`StreamCapacity`] does, and a frame plays
/// only where the pages of the windows over it are in. A priming spread over blocks waits for its
/// pages; one that is due goes on, and a transient in a page that is not in is missed.
///
/// A stereo clip in `f32` with the default capacity holds about 0.8 MiB at speed 1, pages
/// included, against 0.55 MiB for a [`StreamedClip`]; at a speed of 4, 1.9 against 1.7 MiB.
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
    /// As [`StreamedClip::new`](crate::StreamedClip::new), with the vocoder of `settings`.
    ///
    /// # Errors
    ///
    /// [`ClipError`] as [`StreamedClip::new`](crate::StreamedClip::new) gives it.
    pub fn new<T: ClipSource<F>>(
        config: &RenderConfig,
        channels: ChannelMap,
        transport: &Publisher<Transport>,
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

/// What an app reads of a [`StretchedStreamedClip`] node, each count from when the node was made.
/// A clone reads the same counts.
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

/// The control side of a [`StretchedStreamedClip`] node.
///
/// As [`StreamedClipHandle`] and [`StretchedClipHandle`].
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
    /// As [`StretchedClipHandle::set`], for the source's audio.
    ///
    /// # Errors
    ///
    /// [`ClipError`] as [`StreamedClipHandle::set`] and [`StretchedClipHandle::set`] give it.
    pub fn set(&mut self, value: StretchedClipValue<F, Streamed>) -> Result<Generation, ClipError> {
        let reading = reading(&self.settings, value.transients);
        let generation = self.handle.set_read(value.clip.clone(), reading)?;
        self.current = Some(value);
        Ok(generation)
    }

    /// As [`StreamedClipHandle::set_cues`].
    ///
    /// # Errors
    ///
    /// [`ClipError`] as [`StreamedClipHandle::set_cues`] gives it.
    pub fn set_cues(&mut self, cues: &[Beat]) -> Result<Generation, ClipError> {
        self.handle.set_cues(cues)
    }

    /// Another stretched streamed clip node with the value set here now, over `source`, for a
    /// render of its own under `transport`: a node, its handle and its feeder, with the capacity
    /// of this one and no cues.
    ///
    /// # Errors
    ///
    /// [`ClipError`] as [`StretchedStreamedClip::new`] and [`set`](Self::set) give it, and a
    /// `source` of another length than this one's.
    pub fn fork<T: ClipSource<F>>(
        &self,
        config: &RenderConfig,
        transport: &Publisher<Transport>,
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

    /// The settings the node was built with.
    #[must_use]
    pub fn settings(&self) -> VocoderSettings {
        self.settings
    }

    /// As [`StreamedClipHandle::applied`].
    #[must_use]
    pub fn applied(&self) -> Generation {
        self.handle.applied()
    }

    /// As [`StreamedClipHandle::prepared`], with the vocoder primed for the stopped beat.
    #[must_use]
    pub fn prepared(&self) -> Option<Locates> {
        self.handle.prepared()
    }
}
