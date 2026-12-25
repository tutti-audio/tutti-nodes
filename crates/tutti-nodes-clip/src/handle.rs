//! [`ClipHandle`]: the control side of a clip node.

use crate::error::ClipError;
use crate::level::Level;
use crate::node::Clip;
use crate::place::{SHORTEST_SEGMENT, beat_segment_frames};
use crate::value::{ClipAudio, ClipInterpolation, ClipMap, ClipValue};
use arc_lend::Publisher;
use core::fmt;
use std::sync::Arc;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::WindowedSinc;
use tutti_dsp_sample::{BandLimit, Direction, LoopMode, ReadRate, SampleReader};
use tutti_dsp_window::CosineWindow;
use tutti_graph_node::RenderConfig;
use tutti_rt_metrics::{Counter, Gauge, counter, gauge};
use tutti_rt_seqlock::Generation;
use tutti_timeline::tutti_tempo::{TempoMap, TempoView, Transition};
use tutti_timeline::{Locates, TimeMap, Transport};
use tutti_units::{Beat, BeatDuration, Losses, SampleRate, SampleSpan, Seconds};

/// The zero crossings of the sinc each side.
const HALF_WIDTH: f64 = 8.0;

/// The slowest and fastest speeds a sinc is built to band-limit.
const BAND_RATES: (f64, f64) = (2.0, 512.0);

/// The value published to the node.
pub(crate) struct Stored<F: Float> {
    pub(crate) generation: Generation,
    /// Moves when the audio, the layout or the interpolation does.
    pub(crate) content: u64,
    pub(crate) clip: Option<Prepared<F>>,
}

/// A [`ClipValue`] with what the control side builds from it.
pub(crate) struct Prepared<F: Float> {
    pub(crate) audio: ClipAudio<F>,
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
}

/// The control side of a [`Clip`] node: it sets what the node plays.
///
/// [`set`](Self::set) is the door: it refuses, by name, a value the node cannot play, and a
/// refused value changes nothing. The value set is pending until [`applied`](Self::applied) has
/// reached the generation `set` returned. A replaced value's audio is let go of by
/// `Graph::reclaim`, or at the next `set`.
pub struct ClipHandle<F: Float> {
    values: Publisher<Stored<F>>,
    transport: Publisher<Transport>,
    channels: ChannelMap,
    rate: SampleRate,
    current: Option<ClipValue<F>>,
    content: u64,
    issued: Generation,
    band: Option<Arc<BandLimit<F>>>,
    applied: Gauge<Generation>,
    out_of_range: Counter<Losses>,
    other_rate: Counter<Losses>,
    /// One past the locate count the node is prepared for, or 0 for none.
    prepared: Gauge<u64>,
}

impl<F: Float> fmt::Debug for ClipHandle<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClipHandle")
            .field("channels", &self.channels)
            .field("rate", &self.rate)
            .field("current", &self.current)
            .field("issued", &self.issued)
            .finish_non_exhaustive()
    }
}

impl<F: Float> ClipHandle<F> {
    /// The node and the handle of a clip with no value.
    pub(crate) fn pair(
        config: &RenderConfig,
        channels: ChannelMap,
        transport: &Publisher<Transport>,
    ) -> (Clip<F>, Self) {
        let values = Publisher::new(Stored {
            generation: Generation::new(0),
            content: 0,
            clip: None,
        });
        // Each processor reopens the writers.
        let (_, applied) = gauge(Generation::new(0));
        let (_, out_of_range) = counter();
        let (_, other_rate) = counter();
        let (_, prepared) = gauge(0);
        let rate = config.sample_rate();
        let node = Clip {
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
            transport: transport.clone(),
            channels,
            rate,
            current: None,
            content: 0,
            issued: Generation::new(0),
            band: None,
            applied,
            out_of_range,
            other_rate,
            prepared,
        };
        (node, handle)
    }

    /// Publishes `value` for the node to play from its next block on, and returns the generation
    /// [`applied`](Self::applied) reaches once it does. What changes is crossfaded, as a jump of
    /// the transport is.
    ///
    /// It allocates, and lets go of the values the node no longer reads.
    ///
    /// # Errors
    ///
    /// [`ClipError`]: another width than the port's; audio or a published transport at another
    /// rate than the session's; a layout that does not fit the audio, or loops until a release;
    /// a start or a length that is not a finite one; a gain or a fade's length that is not
    /// finite, or a fade-out on a clip with no length; or a segment of the map that reads at a
    /// speed out of range or lasts under 64 output frames. A beat map is measured under the
    /// tempo map published now: a later tempo change that takes a segment out of range leaves
    /// its frames silent and counted in [`out_of_range`](Self::out_of_range).
    pub fn set(&mut self, value: ClipValue<F>) -> Result<Generation, ClipError> {
        let prepared = self.prepare(&value)?;
        let changed = self.current.as_ref().is_none_or(|current| {
            !current.audio.same(&value.audio)
                || current.layout != value.layout
                || current.interpolation != value.interpolation
        });
        self.content += u64::from(changed);
        self.issued = Generation::new(self.issued.get().wrapping_add(1));
        self.band.clone_from(&prepared.band);
        self.values.publish(Stored {
            generation: self.issued,
            content: self.content,
            clip: Some(prepared),
        });
        self.current = Some(value);
        Ok(self.issued)
    }

    /// The generation of the value the node last rendered from; the value of a
    /// [`set`](Self::set) is applied once this [has reached](Generation::has_reached) what it
    /// returned.
    #[must_use]
    pub fn applied(&self) -> Generation {
        self.applied.get()
    }

    /// The [locate count](Transport::locates) the node is prepared for, in the shape
    /// [`Locate::report`](tutti_timeline::Locate::report) takes: `None` while the value of the
    /// last [`set`](Self::set) is not [applied](Self::applied), before the node has rendered,
    /// and under a transport of another rate than the session's.
    ///
    /// The audio of a clip is in memory, so it is prepared for a position from the block in
    /// which it reads the transport on it: a locate waits one block for it, and a skipped node
    /// wakes for that block.
    #[must_use]
    pub fn prepared(&self) -> Option<Locates> {
        // The node writes this before the generation, so once that has reached the set in
        // force, the count read here was written under that set.
        if !self.applied().has_reached(self.issued) {
            return None;
        }
        self.prepared.get().checked_sub(1).map(Locates::new)
    }

    /// The frames left silent because a tempo change took a segment of a beat map out of the
    /// speeds a clip reads at, or under 64 output frames.
    #[must_use]
    pub fn out_of_range(&self) -> Losses {
        self.out_of_range.get()
    }

    /// The frames left silent while a transport of another rate than the session's played.
    #[must_use]
    pub fn other_rate(&self) -> Losses {
        self.other_rate.get()
    }

    /// Another clip node with the value set here now, for a render of its own under
    /// `transport`, such as a bounce while this one plays. A later [`set`](Self::set) on either
    /// handle does not reach the other.
    ///
    /// # Errors
    ///
    /// [`ClipError`] as [`set`](Self::set) gives it for the value under `config` and `transport`.
    pub fn fork(
        &self,
        config: &RenderConfig,
        transport: &Publisher<Transport>,
    ) -> Result<(Clip<F>, Self), ClipError> {
        let (node, mut handle) = Self::pair(config, self.channels, transport);
        if let Some(value) = &self.current {
            handle.set(value.clone())?;
        }
        Ok((node, handle))
    }

    /// Checks `value` and builds what the node reads it with.
    fn prepare(&self, value: &ClipValue<F>) -> Result<Prepared<F>, ClipError> {
        let audio = &value.audio;
        let (session, port) = (self.rate, self.channels.channels());
        if audio.channels() != port {
            return Err(ClipError::Width {
                audio: audio.channels(),
                port,
            });
        }
        if audio.rate() != session {
            return Err(ClipError::Rate {
                audio: audio.rate(),
                session,
            });
        }
        let transport = self.transport.current();
        if transport.rate() != session {
            return Err(ClipError::TransportRate {
                transport: transport.rate(),
                session,
            });
        }
        let layout = value.layout;
        if layout.frames() != audio.frames() {
            return Err(ClipError::Layout {
                layout: layout.frames(),
                audio: audio.frames(),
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
        let fastest = fastest_speed(value, &transport)?;
        let band = match value.interpolation {
            ClipInterpolation::Cubic => None,
            ClipInterpolation::Sinc => Some(self.sinc(fastest)?),
        };
        // The region run on to the file's end, in the direction of play, fits wherever the
        // region does.
        let region = layout.region();
        let run_on = match layout.direction() {
            Direction::Forward => region.start..layout.frames(),
            Direction::Reverse => tutti_units::Samples::ZERO..region.end,
        };
        let run_on = layout.with_region(run_on).unwrap_or(layout);
        Ok(Prepared {
            audio: audio.clone(),
            reader: SampleReader::new(layout),
            run_on: SampleReader::new(run_on),
            start: value.start,
            length: value.length,
            map: value.map.clone(),
            origin: value.region_start(),
            band,
            level: Level::new(value.gain, value.fade_in, value.fade_out, session.get()),
        })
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

/// The fastest a segment of `value` reads under `transport`, refusing a segment out of range or
/// short. 1 for a clip with no map.
fn fastest_speed<F: Float>(value: &ClipValue<F>, transport: &Transport) -> Result<f64, ClipError> {
    let rate = transport.rate().get();
    let mut fastest: f64 = 1.0;
    let mut check = |segment: usize, speeds: [f64; 2], frames: Option<f64>| {
        for speed in speeds {
            if ReadRate::new(speed).is_none() {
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
            let mut view = tempo.view(transport.rate());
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
