//! [`StretchedClip`]: a clip whose pitch is kept at any speed, its handle and its value.

use crate::error::ClipError;
use crate::handle::{ClipHandle, Reading, Shared, StreamedClipHandle};
use crate::level::ClipFade;
use crate::material::Memory;
use crate::settings::VocoderSettings;
use crate::streamed::{ClipFeeder, StreamCapacity, StreamedClip};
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

/// The counts a vocoder's node writes and its handle reads.
#[derive(Clone)]
pub(crate) struct Counts {
    late: Counter<Losses>,
    jumps: Counter<Losses>,
}

impl Counts {
    pub(crate) fn new() -> Self {
        // Each processor reopens the writers.
        let (_, late) = counter();
        let (_, jumps) = counter();
        Self { late, jumps }
    }

    /// The engine of a processor, unless one is alive already.
    pub(crate) fn engine<F: Float + FftFloat>(
        &self,
        config: &RenderConfig,
        channels: ChannelMap,
        settings: &VocoderSettings,
    ) -> Result<Vocoded<F>, PrepareError> {
        let (Some(late), Some(jumps)) = (self.late.reopen(), self.jumps.reopen()) else {
            return Err(PrepareError::failed(ClipError::InUse));
        };
        let channels = channels.channels();
        Ok(Vocoded::new(
            channels,
            settings,
            config.sample_rate(),
            late,
            jumps,
        ))
    }

    pub(crate) fn late(&self) -> Losses {
        self.late.get()
    }

    pub(crate) fn jumps(&self) -> Losses {
        self.jumps.get()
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
/// [`lead`](VocoderSettings::lead) frames before it sounds. One that comes later does the rest of
/// its priming in the block that needs it, which [`late_primings`](StretchedClipHandle::late_primings)
/// counts; what it renders is the same. A [`set`](StretchedClipHandle::set) of other audio or
/// another layout primes in that way too.
///
/// # Jumps while it sounds
///
/// A jump of the position within one roll of the transport while the clip sounds (a loop's wrap
/// inside it, a jump of the map, a tempo map or a map that moves what is read now) takes the
/// vocoder's next frames to the new place without priming: nothing falls silent and nothing comes
/// late, but the frames on either side lie over each other for a window, so the old sound rings
/// into the new and the new one's attacks are smeared for about a window (21 ms at the default).
/// [`unprimed_jumps`](StretchedClipHandle::unprimed_jumps) counts them.
///
/// A seek or a locate of a rolling transport is another roll, for which the vocoder starts again,
/// priming in the block that hears of it: a
/// [late priming](StretchedClipHandle::late_primings). A change of the graph's latency moves the
/// output frames under the clip; past what the vocoder has made it is primed for likewise, and
/// short of that it is a jump. Either way the frames composed before are of another signal than
/// those after, and the two are joined over [`CLIP_FADE`](crate::CLIP_FADE), so nothing steps.
///
/// A locate then a roll has no such cost. A new tempo from the playhead on moves nothing that is
/// read now: the clip goes on at the new speed, with no jump.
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
        let handle = StretchedClipHandle {
            handle,
            settings,
            counts,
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

/// The control side of a [`StretchedClip`] node.
///
/// As [`ClipHandle`].
pub struct StretchedClipHandle<F: Float> {
    handle: ClipHandle<F>,
    settings: VocoderSettings,
    counts: Counts,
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
    /// [`out_of_range`](Self::out_of_range).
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

    /// The primings finished in one block because the clip was due to sound before its paced
    /// priming was done: it came into the graph less than [`lead`](VocoderSettings::lead) ahead,
    /// what it plays or where changed within that, or a rolling transport was moved. Each costs a block some hundreds of
    /// microseconds; what is heard is the same.
    #[must_use]
    pub fn late_primings(&self) -> Losses {
        self.counts.late()
    }

    /// The jumps of a sounding clip taken without priming, each smeared over about a window.
    #[must_use]
    pub fn unprimed_jumps(&self) -> Losses {
        self.counts.jumps()
    }

    /// As [`ClipHandle::applied`].
    #[must_use]
    pub fn applied(&self) -> Generation {
        self.handle.applied()
    }

    /// As [`ClipHandle::out_of_range`].
    #[must_use]
    pub fn out_of_range(&self) -> Losses {
        self.handle.out_of_range()
    }

    /// As [`ClipHandle::other_rate`].
    #[must_use]
    pub fn other_rate(&self) -> Losses {
        self.handle.other_rate()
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
        let handle = StretchedStreamedClipHandle {
            handle,
            settings,
            counts,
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

/// The control side of a [`StretchedStreamedClip`] node.
///
/// As [`StreamedClipHandle`] and [`StretchedClipHandle`].
pub struct StretchedStreamedClipHandle<F: Float> {
    handle: StreamedClipHandle<F>,
    settings: VocoderSettings,
    counts: Counts,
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

    /// As [`StreamedClipHandle::missing`].
    #[must_use]
    pub fn missing(&self) -> Losses {
        self.handle.missing()
    }

    /// As [`StretchedClipHandle::late_primings`].
    #[must_use]
    pub fn late_primings(&self) -> Losses {
        self.counts.late()
    }

    /// As [`StretchedClipHandle::unprimed_jumps`].
    #[must_use]
    pub fn unprimed_jumps(&self) -> Losses {
        self.counts.jumps()
    }

    /// As [`StreamedClipHandle::applied`].
    #[must_use]
    pub fn applied(&self) -> Generation {
        self.handle.applied()
    }

    /// As [`StreamedClipHandle::out_of_range`].
    #[must_use]
    pub fn out_of_range(&self) -> Losses {
        self.handle.out_of_range()
    }

    /// As [`StreamedClipHandle::other_rate`].
    #[must_use]
    pub fn other_rate(&self) -> Losses {
        self.handle.other_rate()
    }

    /// As [`StreamedClipHandle::prepared`], with the vocoder primed for the stopped beat.
    #[must_use]
    pub fn prepared(&self) -> Option<Locates> {
        self.handle.prepared()
    }
}
