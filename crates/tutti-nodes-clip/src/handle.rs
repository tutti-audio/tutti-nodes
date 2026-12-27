//! [`ClipHandle`]: the control side of a clip node.

use crate::error::ClipError;
use crate::level::Level;
use crate::node::Clip;
use crate::place::{SHORTEST_SEGMENT, beat_segment_frames};
use crate::processor::AHEAD;
use crate::streamed::{Cues, StreamCapacity, StreamedClip, StreamedParts};
use crate::value::{ClipAudio, ClipInterpolation, ClipMap, ClipValue, Streamed};
use arc_lend::Publisher;
use core::fmt;
use std::sync::Arc;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::WindowedSinc;
use tutti_dsp_sample::{
    BandLimit, Direction, Interpolation, LoopMode, ReadRate, SamplePoint, SampleReader,
};
use tutti_dsp_window::CosineWindow;
use tutti_graph_node::RenderConfig;
use tutti_nodes_control::PublishedTransport;
use tutti_nodes_stream::ClipSource;
use tutti_rt_metrics::{Counter, Gauge, counter, gauge};
use tutti_rt_seqlock::Generation;
use tutti_timeline::tutti_tempo::{TempoMap, TempoView, Transition};
use tutti_timeline::{Locates, TimeMap, Transport};
use tutti_units::{Beat, BeatDuration, Losses, SampleRate, SampleSpan, Samples, Seconds};

/// The zero crossings of the sinc each side.
const HALF_WIDTH: f64 = 8.0;

/// The slowest and fastest speeds a sinc is built to band-limit.
const BAND_RATES: (f64, f64) = (2.0, 512.0);

/// The value published to the node.
pub(crate) struct Stored<F: Float, A = ClipAudio<F>> {
    pub(crate) generation: Generation,
    /// Moves when the audio, the layout or the interpolation does.
    pub(crate) content: u64,
    /// Moves when the clip's start or time map does: what is read where on the timeline.
    pub(crate) place: u64,
    pub(crate) clip: Option<Prepared<F, A>>,
}

/// The source a vocoder over a clip reads beside the clip's path: its windows, the frames that
/// prime it and what its transient detector looks ahead at.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Reach {
    pub(crate) window: usize,
    pub(crate) hop: usize,
    /// Whether it looks for transients.
    pub(crate) detects: bool,
    /// The output frames its priming takes, in blocks of one frame.
    pub(crate) lead: usize,
}

impl Reach {
    /// `frames` source frames as a count of `2^-32` of one.
    fn counts(frames: f64) -> i128 {
        (frames.ceil() as i128) << 32
    }

    /// The source each side of the path of an output frame that the windows over it read, at
    /// `rate` source frames a frame.
    pub(crate) fn windows(self, rate: f64) -> i128 {
        Self::counts((rate + 1.0) * (self.window / 2) as f64)
    }

    /// The source behind the path of the first frame sounded that a priming reads.
    pub(crate) fn behind(self, rate: f64) -> i128 {
        let looks = if self.detects {
            self.window / 2 + self.hop
        } else {
            0
        };
        self.windows(rate) + Self::counts(rate * (self.window / 2) as f64 + looks as f64)
    }

    /// The source past the path of a frame that is read before it sounds.
    pub(crate) fn ahead(self, rate: f64) -> i128 {
        if !self.detects {
            return self.windows(rate) + Self::counts(rate * AHEAD as f64);
        }
        let margin = self.window + 2 * self.hop;
        let past = (AHEAD + self.window / 2 + margin) as f64;
        Self::counts(rate * past + 2.0 * self.hop as f64)
    }
}

/// How a node reads a value: the speeds it takes, and what its vocoder reads.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Reading {
    pub(crate) speeds: (f64, f64),
    pub(crate) reach: Option<Reach>,
}

impl Reading {
    /// The source read along the path, at any speed [`ReadRate`] holds.
    pub(crate) const DIRECT: Self = Self {
        speeds: (0.0, f64::MAX),
        reach: None,
    };
}

/// Whether two values' time maps are one: the same points, shared.
fn same_map(a: Option<&ClipMap>, b: Option<&ClipMap>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(ClipMap::Seconds(a)), Some(ClipMap::Seconds(b))) => Arc::ptr_eq(a, b),
        (Some(ClipMap::Beats(a)), Some(ClipMap::Beats(b))) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

/// A [`ClipValue`] with what the control side builds from it.
pub(crate) struct Prepared<F: Float, A = ClipAudio<F>> {
    pub(crate) audio: A,
    pub(crate) reader: SampleReader,
    /// The reader with its region run on to the file's end: what the old side of a jump is read
    /// by, so that an end of the region fades as an end of the clip does.
    pub(crate) run_on: SampleReader,
    pub(crate) start: Beat,
    pub(crate) length: Option<BeatDuration>,
    pub(crate) map: Option<ClipMap>,
    /// The source time of the region's start, which a clip with no map starts at.
    pub(crate) origin: f64,
    pub(crate) band: Option<Arc<BandLimit<F>>>,
    pub(crate) level: Level,
    /// The slowest and fastest speeds the node reads at.
    pub(crate) speeds: (f64, f64),
    /// What a vocoder over the clip reads beside its path, `None` for a clip read directly.
    pub(crate) reach: Option<Reach>,
}

impl<F: Float, A> Prepared<F, A> {
    /// Whether the node reads at `speed` source frames an output frame.
    pub(crate) fn reads_at(&self, speed: f64) -> bool {
        ReadRate::new(speed).is_some() && self.speeds.0 <= speed && speed <= self.speeds.1
    }

    /// What the clip is read by.
    pub(crate) fn interpolation(&self) -> Interpolation<'_, F> {
        match &self.band {
            Some(band) => Interpolation::Sinc(band),
            None => Interpolation::CubicHermite,
        }
    }
}

/// A value that a clip can play, from [`ClipHandle::check`] or [`StreamedClipHandle::check`].
///
/// It holds what the node needs, so setting it takes little time.
///
/// # Examples
///
/// See [`ClipHandle::check`].
#[must_use = "a checked value does nothing until it is set"]
pub struct CheckedClipValue<F: Float, A = ClipAudio<F>> {
    value: ClipValue<F, A>,
    prepared: Prepared<F, A>,
    /// The highest speed it reads at.
    fastest: f64,
    channels: ChannelMap,
    rate: SampleRate,
}

impl<F: Float, A: fmt::Debug> fmt::Debug for CheckedClipValue<F, A> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CheckedClipValue")
            .field("value", &self.value)
            .finish_non_exhaustive()
    }
}

/// Counts of the silent frames of a [`Clip`] node, from when it was made.
///
/// A clone reads the same counts.
#[derive(Clone, Debug)]
pub struct ClipReadings {
    /// The frames left silent because a tempo change took a segment of a beat map out of the
    /// speeds a clip reads at, or under 64 output frames.
    pub out_of_range: Counter<Losses>,
    /// The frames left silent while a transport of another rate than the session's played.
    pub other_rate: Counter<Losses>,
}

/// Counts of the silent frames of a [`StreamedClip`] node, from when it was
/// made.
///
/// A clone reads the same counts.
#[derive(Clone, Debug)]
pub struct StreamedClipReadings {
    /// The frames left silent because a tempo change took a segment of a beat map out of the
    /// speeds a clip reads at, or under 64 output frames.
    pub out_of_range: Counter<Losses>,
    /// The frames left silent while a transport of another rate than the session's played.
    pub other_rate: Counter<Losses>,
    /// The frames left silent because their pages were not in: a seek to where nothing was
    /// loaded, a source too slow, or one that failed.
    pub missing: Counter<Losses>,
}

/// Sets what a [`Clip`] node plays.
///
/// [`set`](Self::set) refuses a value the node cannot play, with an error that says why, and a
/// refused value changes nothing. A value is pending until [`applied`](Self::applied) has reached
/// the generation `set` returned. The audio of a replaced value is freed by `Graph::reclaim`, or at
/// the next `set`.
///
/// # Examples
///
/// See the [crate page](crate#examples).
pub struct ClipHandle<F: Float, A = ClipAudio<F>> {
    /// What the app reads of the node.
    pub readings: ClipReadings,
    values: Publisher<Stored<F, A>>,
    transport: PublishedTransport,
    channels: ChannelMap,
    rate: SampleRate,
    current: Option<ClipValue<F, A>>,
    content: u64,
    place: u64,
    issued: Generation,
    band: Option<Arc<BandLimit<F>>>,
    applied: Gauge<Generation>,
    /// One past the locate count the node is prepared for, or 0 for none.
    prepared: Gauge<u64>,
}

/// What a node and its handle share, whatever its audio.
pub(crate) struct Shared<F: Float, A> {
    pub(crate) rate: SampleRate,
    pub(crate) channels: ChannelMap,
    pub(crate) transport: PublishedTransport,
    pub(crate) values: Publisher<Stored<F, A>>,
    pub(crate) applied: Gauge<Generation>,
    pub(crate) out_of_range: Counter<Losses>,
    pub(crate) other_rate: Counter<Losses>,
    pub(crate) prepared: Gauge<u64>,
}

impl<F: Float, A: fmt::Debug> fmt::Debug for ClipHandle<F, A> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClipHandle")
            .field("channels", &self.channels)
            .field("rate", &self.rate)
            .field("current", &self.current)
            .field("issued", &self.issued)
            .finish_non_exhaustive()
    }
}

impl<F: Float, A: Send + Sync + 'static> ClipHandle<F, A> {
    /// The width of the port.
    #[cfg(feature = "fft")]
    pub(crate) fn channels(&self) -> ChannelMap {
        self.channels
    }

    /// What the node and the handle of a clip with no value are made of.
    pub(crate) fn pair(
        config: &RenderConfig,
        channels: ChannelMap,
        transport: impl Into<PublishedTransport>,
    ) -> (Shared<F, A>, Self) {
        let transport = transport.into();
        let values = Publisher::new(Stored {
            generation: Generation::new(0),
            content: 0,
            place: 0,
            clip: None,
        });
        // Each processor reopens the writers.
        let (_, applied) = gauge(Generation::new(0));
        let (_, out_of_range) = counter();
        let (_, other_rate) = counter();
        let (_, prepared) = gauge(0);
        let rate = config.sample_rate();
        let node = Shared {
            rate,
            channels,
            transport: transport.clone(),
            values: values.clone(),
            applied: applied.clone(),
            out_of_range: out_of_range.clone(),
            other_rate: other_rate.clone(),
            prepared: prepared.clone(),
        };
        let handle = Self {
            values,
            transport,
            channels,
            rate,
            current: None,
            content: 0,
            place: 0,
            issued: Generation::new(0),
            band: None,
            applied,
            readings: ClipReadings {
                out_of_range,
                other_rate,
            },
            prepared,
        };
        (node, handle)
    }

    /// Returns the generation of the value the node last played.
    ///
    /// The value of a [`set`](Self::set) is applied once this
    /// [has reached](Generation::has_reached) what `set` returned. See
    /// [`Clip`](crate::Clip#examples).
    #[must_use]
    pub fn applied(&self) -> Generation {
        self.applied.get()
    }

    /// Returns the [locate count](Transport::locates) the node is ready for, if it is.
    ///
    /// Give it to [`Locate::report`](tutti_timeline::Locate::report). It is `None` while the value
    /// of the last [`set`](Self::set) is not [applied](Self::applied), before the node has
    /// rendered, and under a transport of another sample rate than the graph's.
    ///
    /// The audio of a [`Clip`] is in memory, so it is ready for a position from the
    /// block in which it reads the transport there. A locate waits one block for it, and a skipped
    /// node wakes for that block.
    #[must_use]
    pub fn prepared(&self) -> Option<Locates> {
        // The node writes this before the generation, so once that has reached the set in
        // force, the count read here was written under that set.
        if !self.applied().has_reached(self.issued) {
            return None;
        }
        self.prepared.get().checked_sub(1).map(Locates::new)
    }

    /// Publishes `prepared`, built from `value`. `changed` says that what the node reads, or how,
    /// is not what the value before it read.
    fn publish(
        &mut self,
        value: ClipValue<F, A>,
        prepared: Prepared<F, A>,
        changed: bool,
    ) -> Generation {
        self.content += u64::from(changed);
        self.place += u64::from(self.current.as_ref().is_some_and(|old| {
            old.start != value.start || !same_map(old.map.as_ref(), value.map.as_ref())
        }));
        self.issued = Generation::new(self.issued.get().wrapping_add(1));
        self.band.clone_from(&prepared.band);
        self.values.publish(Stored {
            generation: self.issued,
            content: self.content,
            place: self.place,
            clip: Some(prepared),
        });
        self.current = Some(value);
        self.issued
    }

    /// Checks what of `value` does not depend on its audio, against audio of `frames` frames, and
    /// builds what the node reads it with. Returns it and the fastest speed of the value.
    fn prepare(
        &self,
        value: ClipValue<F, A>,
        audio: A,
        frames: Samples,
        reading: Reading,
    ) -> Result<CheckedClipValue<F, A>, ClipError> {
        let session = self.rate;
        let transport = self.transport.current();
        if transport.sample_rate() != session {
            return Err(ClipError::TransportRate {
                transport: transport.sample_rate(),
                session,
            });
        }
        let layout = value.layout;
        if layout.frames() != frames {
            return Err(ClipError::Layout {
                layout: layout.frames(),
                audio: frames,
            });
        }
        if matches!(layout.loop_mode(), LoopMode::UntilRelease(_)) {
            return Err(ClipError::UntilRelease);
        }
        if !value.start.get().is_finite() {
            return Err(ClipError::Start);
        }
        if let Some(length) = value.length
            && !(length.get() > 0.0 && length.get().is_finite())
        {
            return Err(ClipError::Length { length });
        }
        if !value.gain.get().is_finite() {
            return Err(ClipError::Gain);
        }
        for fade in [value.fade_in, value.fade_out].into_iter().flatten() {
            let length = fade.length;
            if !(length.get() >= 0.0 && length.get().is_finite()) {
                return Err(ClipError::FadeLength { length });
            }
        }
        if value.fade_out.is_some() && value.length.is_none() {
            return Err(ClipError::FadeOutWithoutEnd);
        }
        let fastest = fastest_speed(&value, &transport, reading.speeds)?;
        let band = match value.interpolation {
            ClipInterpolation::Cubic => None,
            ClipInterpolation::Sinc => Some(self.sinc(fastest)?),
        };
        // The region run on to the file's end, in the direction of play, fits wherever the
        // region does.
        let region = layout.region();
        let run_on = match layout.direction() {
            Direction::Forward => region.start..layout.frames(),
            Direction::Reverse => Samples::ZERO..region.end,
        };
        let run_on = layout.with_region(run_on).unwrap_or(layout);
        let prepared = Prepared {
            audio,
            reader: SampleReader::new(layout),
            run_on: SampleReader::new(run_on),
            start: value.start,
            length: value.length,
            map: value.map.clone(),
            origin: value.region_start(session),
            band,
            level: Level::new(value.gain, value.fade_in, value.fade_out, session.get()),
            speeds: reading.speeds,
            reach: reading.reach,
        };
        Ok(CheckedClipValue {
            value,
            prepared,
            fastest,
            channels: self.channels,
            rate: self.rate,
        })
    }

    /// Returns `value`, which this handle checked, or that of a node like this one.
    #[track_caller]
    fn assert_checked_for_this(&self, value: CheckedClipValue<F, A>) -> CheckedClipValue<F, A> {
        assert!(
            value.channels.channels() == self.channels.channels() && value.rate == self.rate,
            "the value was checked for a clip with other channels or another sample rate"
        );
        value
    }

    /// The sinc that band-limits a speed of `fastest`: the one built last, if it does.
    fn sinc(&self, fastest: f64) -> Result<Arc<BandLimit<F>>, ClipError> {
        let (least, most) = BAND_RATES;
        let step = fastest.clamp(least, most).ceil() as u32;
        let max = ReadRate::clamped(f64::from(step.next_power_of_two()));
        if let Some(band) = self.band.as_ref().filter(|band| band.max_rate() == max) {
            return Ok(Arc::clone(band));
        }
        // A cutoff of 1 and a half-width above 0 are a kernel.
        let kernel = WindowedSinc::new(1.0, HALF_WIDTH, CosineWindow::BLACKMAN_HARRIS)
            .expect("a kernel of cutoff 1 and half-width 8");
        Ok(Arc::new(BandLimit::new(&kernel, max)?))
    }
}

impl<F: Float> ClipHandle<F> {
    /// Sets what the node plays from its next block on, and returns its [`Generation`].
    ///
    /// What changes is crossfaded, as a jump of the transport is. It allocates, and frees the
    /// values the node no longer reads.
    ///
    /// # Errors
    ///
    /// Returns [`ClipError`] if:
    ///
    /// - the audio has another number of channels than the node's output;
    /// - the audio, or the published transport, is at another sample rate than the graph's;
    /// - the layout does not fit the audio, or loops until a release;
    /// - the start or the length is not a finite number;
    /// - the gain or a fade's length is not finite, or there is a fade-out on a clip with no
    ///   length;
    /// - a segment of the time map reads at a speed out of range or lasts under 64 output frames.
    ///
    /// A beat map is measured under the tempo map published now. A later tempo change that takes a
    /// segment out of range leaves its frames silent, counted in
    /// [`out_of_range`](ClipReadings::out_of_range).
    ///
    /// # Examples
    ///
    /// A fade-out needs a length:
    ///
    /// ```
    /// use std::sync::Arc;
    /// use tutti_buffers::{AudioBuf, ChannelMap};
    /// use tutti_dsp_interpolation::Law;
    /// use tutti_dsp_sample::SampleLayout;
    /// use tutti_graph_node::RenderConfig;
    /// use tutti_nodes_clip::tutti_timeline::Transport;
    /// use tutti_nodes_clip::{Clip, ClipAudio, ClipError, ClipFade, ClipValue, TransportPublisher};
    /// use tutti_tempo::TempoMap;
    /// use tutti_units::{Beat, Bpm, SampleRate, Samples, Seconds};
    ///
    /// let transport = TransportPublisher::new(Transport::new(
    ///     TempoMap::constant(Bpm::new(120.0).unwrap()),
    ///     Default::default(),
    ///     SampleRate::HZ_48000,
    ///     Samples::new(512),
    /// ));
    /// let (_clip, mut handle) =
    ///     Clip::<f32>::new(&RenderConfig::default(), ChannelMap::MONO, &transport);
    /// let take = Arc::new(AudioBuf::from_mono(SampleRate::HZ_48000, &[0.0f32; 100]));
    /// let layout = SampleLayout::new(take.frames())?;
    /// let fade = ClipFade::new(Seconds::new(0.001), Law::Linear);
    /// let value = ClipValue::new(ClipAudio::Float(take), layout, Beat::ZERO).with_fade_out(fade);
    /// assert_eq!(handle.set(value), Err(ClipError::FadeOutWithoutEnd));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn set(&mut self, value: ClipValue<F>) -> Result<Generation, ClipError> {
        self.set_read(value, Reading::DIRECT)
    }

    /// Checks `value` as [`set`](Self::set) does, and changes nothing yet.
    ///
    /// Use it to change several clips together, or none: check them all, then give each result to
    /// [`set_checked`](Self::set_checked), which cannot fail.
    ///
    /// # Errors
    ///
    /// Returns [`ClipError`] as [`set`](Self::set) does.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_clip::{ClipError, ClipHandle, ClipValue};
    ///
    /// /// Sets both clips, or none if one of them cannot play its value.
    /// fn set_both(
    ///     clips: &mut [ClipHandle<f32>; 2],
    ///     [first, second]: [ClipValue<f32>; 2],
    /// ) -> Result<(), ClipError> {
    ///     let first = clips[0].check(first)?;
    ///     let second = clips[1].check(second)?;
    ///     clips[0].set_checked(first);
    ///     clips[1].set_checked(second);
    ///     Ok(())
    /// }
    /// ```
    pub fn check(&self, value: ClipValue<F>) -> Result<CheckedClipValue<F>, ClipError> {
        self.check_read(value, Reading::DIRECT)
    }

    /// Sets a value from [`check`](Self::check), as [`set`](Self::set) does.
    ///
    /// The check still holds if the tempo has changed since: a segment of a beat map that is out of
    /// range now is silent, as after a tempo change under a value that is set.
    ///
    /// # Panics
    ///
    /// If the value was checked by the handle of a node with other channels or another sample rate.
    #[track_caller]
    pub fn set_checked(&mut self, value: CheckedClipValue<F>) -> Generation {
        let CheckedClipValue {
            value, prepared, ..
        } = self.assert_checked_for_this(value);
        let changed = self.current.as_ref().is_none_or(|current| {
            !current.audio.same(&value.audio)
                || current.layout != value.layout
                || current.interpolation != value.interpolation
        });
        self.publish(value, prepared, changed)
    }

    /// [`check`](Self::check) for a node that reads as `reading` says.
    fn check_read(
        &self,
        value: ClipValue<F>,
        reading: Reading,
    ) -> Result<CheckedClipValue<F>, ClipError> {
        let audio = &value.audio;
        let (session, port) = (self.rate, self.channels.channels());
        if audio.channels() != port {
            return Err(ClipError::Width {
                audio: audio.channels(),
                port,
            });
        }
        if audio.sample_rate() != session {
            return Err(ClipError::Rate {
                audio: audio.sample_rate(),
                session,
            });
        }
        let (audio, frames) = (audio.clone(), audio.frames());
        self.prepare(value, audio, frames, reading)
    }

    /// [`set`](Self::set) for a node that reads as `reading` says.
    pub(crate) fn set_read(
        &mut self,
        value: ClipValue<F>,
        reading: Reading,
    ) -> Result<Generation, ClipError> {
        let value = self.check_read(value, reading)?;
        Ok(self.set_checked(value))
    }

    /// Creates another clip node with the value set here now, under `transport`.
    ///
    /// Use it for a render of its own, such as an export while this one plays. A later
    /// [`set`](Self::set) on either handle does not reach the other.
    ///
    /// # Errors
    ///
    /// Returns [`ClipError`] as [`set`](Self::set) does for the value under `config` and
    /// `transport`.
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_graph_node::RenderConfig;
    /// # use tutti_nodes_clip::tutti_timeline::Transport;
    /// # use tutti_nodes_clip::{Clip, ClipError, ClipHandle, TransportPublisher};
    /// /// A second node for the export, which follows a transport of its own.
    /// fn for_export(
    ///     handle: &ClipHandle<f32>,
    ///     transport: &TransportPublisher,
    /// ) -> Result<(Clip<f32>, ClipHandle<f32>), ClipError> {
    ///     handle.fork(&RenderConfig::default(), transport)
    /// }
    /// ```
    pub fn fork(
        &self,
        config: &RenderConfig,
        transport: impl Into<PublishedTransport>,
    ) -> Result<(Clip<F>, Self), ClipError> {
        let (node, mut handle) = Clip::new(config, self.channels, transport);
        if let Some(value) = &self.current {
            handle.set(value.clone())?;
        }
        Ok((node, handle))
    }
}

/// What a streamed clip's handle checks a value against.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SourceBounds {
    pub(crate) frames: Samples,
    pub(crate) most: ReadRate,
}

/// Sets what a [`StreamedClip`] node plays.
///
/// It is as [`ClipHandle`], for a value that holds no audio. See the
/// [`StreamedClip` example](crate::StreamedClip#examples).
pub struct StreamedClipHandle<F: Float> {
    /// What the app reads of the node.
    pub readings: StreamedClipReadings,
    handle: ClipHandle<F, Streamed>,
    source: SourceBounds,
    capacity: StreamCapacity,
    cues: Publisher<Cues>,
    cued: Generation,
}

impl<F: Float> fmt::Debug for StreamedClipHandle<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.handle.fmt(f)
    }
}

impl<F: Float> StreamedClipHandle<F> {
    pub(crate) fn new(
        handle: ClipHandle<F, Streamed>,
        source: SourceBounds,
        capacity: StreamCapacity,
        missing: Counter<Losses>,
        cues: Publisher<Cues>,
    ) -> Self {
        let ClipReadings {
            out_of_range,
            other_rate,
        } = handle.readings.clone();
        Self {
            readings: StreamedClipReadings {
                out_of_range,
                other_rate,
                missing,
            },
            handle,
            source,
            capacity,
            cues,
            cued: Generation::new(0),
        }
    }

    /// Replaces the list of cues: beats you may jump to, whose pages are kept loaded.
    ///
    /// The feeder loads them from its next [`fill`](crate::ClipFeeder::fill) on, as
    /// [`Target::Cue`](crate::Target::Cue)s. Returns the generation that
    /// [`Filled::Ready`](crate::Filled::Ready) reaches in `cues_sent`, and that each target names.
    ///
    /// # Errors
    ///
    /// Returns [`ClipError`] if there are more cues than the capacity has room for, or if one is
    /// not a finite beat. The list set before stays.
    ///
    /// # Examples
    ///
    /// See [`ClipFeeder`](crate::ClipFeeder#examples).
    pub fn set_cues(&mut self, cues: &[Beat]) -> Result<Generation, ClipError> {
        let most = self.capacity.cues;
        if cues.len() > most {
            let cues = cues.len();
            return Err(ClipError::Cues { cues, most });
        }
        if let Some(place) = cues.iter().position(|beat| !beat.get().is_finite()) {
            return Err(ClipError::Cue { place });
        }
        self.cued = Generation::new(self.cued.get().wrapping_add(1));
        self.cues.publish(Cues {
            generation: self.cued,
            beats: cues.into(),
        });
        Ok(self.cued)
    }

    /// Returns the [locate count](Transport::locates) the node is ready for, if it is.
    ///
    /// Give it to [`Locate::report`](tutti_timeline::Locate::report). It is `None` as
    /// [`ClipHandle::prepared`] is: while the value set last is not applied, before the node has
    /// rendered, and under a transport of another sample rate.
    ///
    /// While the transport is stopped, the node is ready once it has the pages that a play from
    /// there reads first: the capacity's margin, or its lookahead where that is shorter. That takes
    /// the feeder's [`fill`](crate::ClipFeeder::fill)s and a block. The feeder's
    /// [`Filled::Ready`](crate::Filled::Ready) says only that the pages were sent.
    ///
    /// A further locate or a [`set`](Self::set) prepares again, and the node does not report idle
    /// until it is ready. While the transport plays, it is ready while the frames prepared ahead
    /// have their pages.
    #[must_use]
    pub fn prepared(&self) -> Option<Locates> {
        self.handle.prepared()
    }

    /// Creates another streamed clip node with the value set here now, over `source`.
    ///
    /// It returns a node, its handle and its feeder, with the capacity of this one and no cues. Use
    /// it for a render of its own under `transport`, such as an export while this one plays. A
    /// later [`set`](Self::set) on either handle does not reach the other.
    ///
    /// # Errors
    ///
    /// Returns [`ClipError`] as [`StreamedClip::new`](crate::StreamedClip::new) and
    /// [`set`](Self::set) do, and if `source` has another length than this one's.
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_graph_node::RenderConfig;
    /// # use tutti_nodes_clip::tutti_nodes_stream::MemorySource;
    /// # use tutti_nodes_clip::tutti_timeline::Transport;
    /// # use tutti_nodes_clip::{ClipError, TransportPublisher, StreamedClipHandle, StreamedParts};
    /// /// A second stream of the same recording, for an export.
    /// fn for_export(
    ///     handle: &StreamedClipHandle<f32>,
    ///     transport: &TransportPublisher,
    ///     source: MemorySource,
    /// ) -> Result<StreamedParts<f32, MemorySource>, ClipError> {
    ///     handle.fork(&RenderConfig::default(), transport, source)
    /// }
    /// ```
    pub fn fork<T: ClipSource<F>>(
        &self,
        config: &RenderConfig,
        transport: impl Into<PublishedTransport>,
        source: T,
    ) -> Result<StreamedParts<F, T>, ClipError>
    where
        F: SamplePoint<F>,
    {
        let frames = self.source.frames;
        if source.frames() != frames {
            return Err(ClipError::OtherSource {
                frames: source.frames(),
                expected: frames,
            });
        }
        let channels = self.handle.channels;
        let (node, mut handle, feeder) =
            StreamedClip::new(config, channels, transport, source, self.capacity)?;
        if let Some(value) = &self.handle.current {
            handle.set(value.clone())?;
        }
        Ok((node, handle, feeder))
    }

    /// Sets what the node plays, as [`ClipHandle::set`] does, for the source's audio.
    ///
    /// # Errors
    ///
    /// Returns [`ClipError`] as [`ClipHandle::set`] does, and if the layout has another length than
    /// the source's or the speed is above the capacity's [`max_speed`](crate::StreamCapacity).
    ///
    /// # Examples
    ///
    /// See [`StreamedClip`](crate::StreamedClip#examples).
    pub fn set(&mut self, value: ClipValue<F, Streamed>) -> Result<Generation, ClipError> {
        self.set_read(value, Reading::DIRECT)
    }

    /// Checks `value` as [`set`](Self::set) does, and changes nothing yet. See
    /// [`ClipHandle::check`].
    ///
    /// # Errors
    ///
    /// Returns [`ClipError`] as [`set`](Self::set) does.
    pub fn check(
        &self,
        value: ClipValue<F, Streamed>,
    ) -> Result<CheckedClipValue<F, Streamed>, ClipError> {
        self.check_read(value, Reading::DIRECT)
    }

    /// Sets a value from [`check`](Self::check), as [`ClipHandle::set_checked`] does.
    ///
    /// The speeds of a beat map are those at the time of the check. If a tempo change has taken one
    /// above the capacity since, its pages can come too late, as after a tempo change under a value
    /// that is set.
    ///
    /// # Panics
    ///
    /// If the value was checked by the handle of another node, and this one cannot play it: the
    /// channels, the sample rate or the length of the source are others, or a speed at the time of
    /// the check is above the capacity.
    #[track_caller]
    pub fn set_checked(&mut self, value: CheckedClipValue<F, Streamed>) -> Generation {
        let CheckedClipValue {
            value,
            prepared,
            fastest,
            ..
        } = self.handle.assert_checked_for_this(value);
        let SourceBounds { frames, most } = self.source;
        assert!(
            value.layout.frames() == frames && fastest <= most.get(),
            "the value was checked for a clip with another source or capacity"
        );
        let changed = self.handle.current.as_ref().is_none_or(|current| {
            current.layout != value.layout || current.interpolation != value.interpolation
        });
        self.handle.publish(value, prepared, changed)
    }

    /// [`check`](Self::check) for a node that reads as `reading` says.
    fn check_read(
        &self,
        value: ClipValue<F, Streamed>,
        reading: Reading,
    ) -> Result<CheckedClipValue<F, Streamed>, ClipError> {
        let SourceBounds { frames, most } = self.source;
        let checked = self.handle.prepare(value, Streamed, frames, reading)?;
        if checked.fastest > most.get() {
            let speed = checked.fastest;
            return Err(ClipError::Capacity { speed, most });
        }
        Ok(checked)
    }

    /// The width of the port.
    #[cfg(feature = "fft")]
    pub(crate) fn channels(&self) -> ChannelMap {
        self.handle.channels
    }

    /// The frames of the source and the capacity the node was built with.
    #[cfg(feature = "fft")]
    pub(crate) fn built(&self) -> (Samples, StreamCapacity) {
        (self.source.frames, self.capacity)
    }

    /// [`set`](Self::set) for a node that reads as `reading` says.
    pub(crate) fn set_read(
        &mut self,
        value: ClipValue<F, Streamed>,
        reading: Reading,
    ) -> Result<Generation, ClipError> {
        let value = self.check_read(value, reading)?;
        Ok(self.set_checked(value))
    }

    /// Returns the generation of the value the node last played, as [`ClipHandle::applied`] does.
    #[must_use]
    pub fn applied(&self) -> Generation {
        self.handle.applied()
    }
}

/// The fastest a segment of `value` reads under `transport`, refusing a segment out of range or
/// short. 1 for a clip with no map.
fn fastest_speed<F: Float, A>(
    value: &ClipValue<F, A>,
    transport: &Transport,
    (least, most): (f64, f64),
) -> Result<f64, ClipError> {
    let rate = transport.sample_rate().get();
    let mut fastest: f64 = 1.0;
    let mut check = |segment: usize, speeds: [f64; 2], frames: Option<f64>| {
        for speed in speeds {
            if ReadRate::new(speed).is_none() || speed < least || speed > most {
                return Err(ClipError::Speed {
                    segment,
                    rate: speed,
                });
            }
            fastest = fastest.max(speed);
        }
        match frames.filter(|frames| *frames < SHORTEST_SEGMENT - 1e-6) {
            Some(frames) => Err(ClipError::ShortSegment {
                segment,
                frames: SampleSpan::clamped(frames),
            }),
            None => Ok(()),
        }
    };
    match &value.map {
        // A clip with no map reads at 1, which every node does.
        None => {}
        Some(ClipMap::Seconds(map)) => {
            let segments = map.segments();
            for (i, segment) in segments.iter().enumerate() {
                let frames = segments
                    .get(i + 1)
                    .map(|next: &tutti_timeline::Segment<Seconds>| {
                        (next.start.get() - segment.start.get()) * rate
                    });
                let speed = segment.slope.get();
                check(i, [speed, speed], frames)?;
            }
        }
        Some(ClipMap::Beats(map)) => {
            let tempo = transport.tempo_map();
            let mut view = tempo.view(transport.sample_rate());
            for (i, segment) in map.segments().iter().enumerate() {
                let (slowest, quickest) =
                    tempo_range(tempo, &mut view, value.start, value.length, map, i);
                let speed = |bpm: f64| segment.slope.get() * bpm / 60.0;
                let frames = beat_segment_frames(&mut view, value.start, map, i, rate);
                check(i, [speed(slowest), speed(quickest)], frames)?;
            }
        }
    }
    Ok(fastest)
}

/// The slowest and fastest tempo, in beats a minute, while segment `index` of `map` is in force.
fn tempo_range(
    tempo: &TempoMap,
    view: &mut TempoView<'_>,
    start: Beat,
    length: Option<BeatDuration>,
    map: &TimeMap<Beat>,
    index: usize,
) -> (f64, f64) {
    let segments = map.segments();
    // The first segment also reads what is before its start.
    let from = if index == 0 {
        0.0
    } else {
        segments[index].start.get()
    };
    let to = segments
        .get(index + 1)
        .map(|next| next.start.get())
        .or(length.map(BeatDuration::get))
        .map(|to| to.max(from));
    let (from, to) = (start.get() + from, to.map(|to| start.get() + to));
    let first = view.tempo_at(Beat::new(from)).get();
    let mut range = (first, first);
    let mut take = |bpm: f64| range = (range.0.min(bpm), range.1.max(bpm));
    if let Some(to) = to {
        take(view.tempo_at(Beat::new(to)).get());
    }
    // A tempo moves one way from a point to the next, so its extremes are at points.
    for point in tempo.points() {
        let beat = point.beat.get();
        if beat > from && to.is_none_or(|to| beat < to) {
            take(point.tempo.get());
        }
        if let Transition::RampTime { end: Some(end) } | Transition::RampBeats { end: Some(end) } =
            point.transition
            && beat < to.unwrap_or(f64::INFINITY)
        {
            take(end.get());
        }
    }
    range
}
