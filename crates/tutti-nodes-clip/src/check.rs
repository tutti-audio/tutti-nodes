//! Whether a config can be played, and what the processor is given for it.

use std::sync::Arc;

use tutti_buffers::{Float, InterleavedMut, SignalSpec};
use tutti_dsp_interpolation::WindowedSinc;
use tutti_dsp_sample::{
    BandLimit, Direction, Interpolation, LoopMode, ReadRate, SampleLayout, SampleReader,
};
use tutti_dsp_window::CosineWindow;
use tutti_nodes_stream::{ClipSource, ResampledSource};
use tutti_timeline::tutti_tempo::{TempoMap, TempoView, Transition};
use tutti_timeline::{TimeMap, Transport};
use tutti_units::{Beat, BeatDuration, Frame, SampleRate, SampleSpan, Samples, Seconds};

use crate::config::{ClipConfig, ClipPitch, ClipSound, SoundKind, rescale_layout};
use crate::error::ClipError;
use crate::gain_envelope::GainEnvelope;
use crate::place::{MIN_SEGMENT_FRAMES, beat_segment_frames};
use crate::processor::COMPOSE_AHEAD_FRAMES;
use crate::value::{ClipAudio, ClipInterpolation, ClipMap};

/// What a processor reads from: loaded audio, or `None` for the pages of a source.
pub(crate) type LoadedAudio<F> = Option<ClipAudio<F>>;

const SINC_HALF_WIDTH: f64 = 8.0;

/// The rates a sinc is built between.
const SINC_MAX_RATE_RANGE: (f64, f64) = (2.0, 512.0);

/// The value published to the node.
pub(crate) struct PublishedConfig<F: Float, A = LoadedAudio<F>> {
    /// Counts the values published, from 0.
    pub(crate) config_version: u64,
    /// Moves when the audio, the layout or the interpolation does.
    pub(crate) audio_version: u64,
    /// Moves when the clip's start or time map does: what is read where on the timeline.
    pub(crate) placement_version: u64,
    pub(crate) clip: Option<PreparedConfig<F, A>>,
}

/// The source a vocoder over a clip reads beside the clip's path: its windows, the frames that
/// prime it and what its transient detector looks ahead at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct VocoderReadRange {
    pub(crate) window: usize,
    pub(crate) hop: usize,
    /// Whether it looks for transients.
    pub(crate) has_transient_detector: bool,
    /// The output frames its priming takes, in blocks of one frame.
    pub(crate) priming_frames: usize,
}

impl VocoderReadRange {
    /// `frames` source frames as a count of `2^-32` of one.
    fn to_fixed_point(frames: f64) -> i128 {
        (frames.ceil() as i128) << 32
    }

    /// The source each side of the path of an output frame that the windows over it read, at
    /// `rate` source frames a frame.
    pub(crate) fn frames_each_side(self, rate: f64) -> i128 {
        Self::to_fixed_point((rate + 1.0) * (self.window / 2) as f64)
    }

    /// The source behind the path of the first frame sounded that a priming reads.
    pub(crate) fn frames_before(self, rate: f64) -> i128 {
        let looks = if self.has_transient_detector {
            self.window / 2 + self.hop
        } else {
            0
        };
        self.frames_each_side(rate)
            + Self::to_fixed_point(rate * (self.window / 2) as f64 + looks as f64)
    }

    /// The source past the path of a frame that is read before it sounds.
    pub(crate) fn frames_after(self, rate: f64) -> i128 {
        if !self.has_transient_detector {
            return self.frames_each_side(rate)
                + Self::to_fixed_point(rate * COMPOSE_AHEAD_FRAMES as f64);
        }
        let margin = self.window + 2 * self.hop;
        let past = (COMPOSE_AHEAD_FRAMES + self.window / 2 + margin) as f64;
        Self::to_fixed_point(rate * past + 2.0 * self.hop as f64)
    }
}

/// How a node reads a value: the speeds it takes, and what its vocoder reads.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ReadRequirements {
    pub(crate) speeds: (f64, f64),
    pub(crate) vocoder_read_range: Option<VocoderReadRange>,
}

impl ReadRequirements {
    /// The source read along the path, at any speed [`ReadRate`] holds.
    pub(crate) const WITHOUT_VOCODER: Self = Self {
        speeds: (0.0, f64::MAX),
        vocoder_read_range: None,
    };
}

/// Whether two values' time maps are one: the same points, shared.
fn is_same_time_map(a: Option<&ClipMap>, b: Option<&ClipMap>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(ClipMap::Seconds(a)), Some(ClipMap::Seconds(b))) => Arc::ptr_eq(a, b),
        (Some(ClipMap::Beats(a)), Some(ClipMap::Beats(b))) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

/// A config with what the control side builds from it.
pub(crate) struct PreparedConfig<F: Float, A = LoadedAudio<F>> {
    pub(crate) audio: A,
    pub(crate) reader: SampleReader,
    /// The reader with its region run on to the file's end: what the old side of a jump is read
    /// by, so that an end of the region fades as an end of the clip does.
    pub(crate) reader_to_file_end: SampleReader,
    pub(crate) start: Beat,
    pub(crate) length: Option<BeatDuration>,
    pub(crate) map: Option<ClipMap>,
    /// The source time of the region's start, which a clip with no map starts at.
    pub(crate) region_start_seconds: f64,
    pub(crate) band_limit: Option<Arc<BandLimit<F>>>,
    pub(crate) envelope: GainEnvelope,
    /// The slowest and fastest speeds the node reads at.
    pub(crate) speeds: (f64, f64),
    /// What a vocoder over the clip reads beside its path, `None` for a clip read directly.
    pub(crate) vocoder_read_range: Option<VocoderReadRange>,
}

impl<F: Float, A> PreparedConfig<F, A> {
    /// Whether the node reads at `speed` source frames an output frame.
    pub(crate) fn can_read_at_speed(&self, speed: f64) -> bool {
        ReadRate::new(speed).is_some() && self.speeds.0 <= speed && speed <= self.speeds.1
    }

    /// What the clip is read by.
    pub(crate) fn interpolation(&self) -> Interpolation<'_, F> {
        match &self.band_limit {
            Some(band) => Interpolation::Sinc(band),
            None => Interpolation::CubicHermite,
        }
    }
}

/// A config that can be played.
pub(crate) struct CheckedConfig<F: Float> {
    /// The layout in the frames the clip reads.
    pub(crate) layout: SampleLayout,
    pub(crate) requirements: ReadRequirements,
    pub(crate) band_limit: Option<Arc<BandLimit<F>>>,
}

/// The frames that a sound of `frames` at `from` has when read at `to`, as
/// [`ResampledSource`] counts them.
pub(crate) fn frames_at_rate(frames: Samples, from: SampleRate, to: SampleRate) -> Samples {
    if from == to {
        return frames;
    }
    // Both are whole numbers of hertz, or `ResampledSource` refuses them.
    let (from, to) = (from.get() as u128, to.get() as u128);
    let converted = (frames.get() as u128 * to).div_ceil(from.max(1));
    Samples::new(usize::try_from(converted).unwrap_or(usize::MAX))
}

/// A source with the form of a sound and no audio, to ask [`ResampledSource`] whether it converts.
struct EmptySource(SignalSpec, Samples);

impl ClipSource<f32> for EmptySource {
    type Error = std::convert::Infallible;

    fn spec(&self) -> SignalSpec {
        self.0
    }

    fn frames(&self) -> Samples {
        self.1
    }

    fn position(&self) -> Frame {
        Frame::ZERO
    }

    fn seek(&mut self, _: Frame) -> Result<(), Self::Error> {
        Ok(())
    }

    fn read(&mut self, _: InterleavedMut<'_, f32>) -> Result<Samples, Self::Error> {
        Ok(Samples::ZERO)
    }
}

/// Checks what of a sound never changes while its clip lives: that it can be read at `session`,
/// and its capacity.
pub(crate) fn check_sound<F: Float>(
    sound: &ClipSound<F>,
    session: SampleRate,
) -> Result<(), ClipError> {
    let SoundKind::Streamed(source, capacity) = &sound.kind else {
        return Ok(());
    };
    let lookahead = capacity.lookahead;
    if !(lookahead.get().is_finite() && lookahead.get() >= 0.0) {
        return Err(ClipError::Lookahead { lookahead });
    }
    let margin = capacity.margin;
    if !(margin.get().is_finite() && margin.get() >= 0.0) {
        return Err(ClipError::Margin { margin });
    }
    if ResampledSource::<f32, _>::new(EmptySource(source.spec, source.frames), session).is_err() {
        return Err(ClipError::Rate {
            audio: source.spec.sample_rate,
            session,
        });
    }
    Ok(())
}

fn read_requirements(pitch: ClipPitch) -> (ClipInterpolation, ReadRequirements) {
    match pitch {
        ClipPitch::FollowsSpeed(interpolation) => {
            (interpolation, ReadRequirements::WITHOUT_VOCODER)
        }
        #[cfg(feature = "fft")]
        ClipPitch::Kept(settings) => (ClipInterpolation::Cubic, settings.read_requirements()),
    }
}

/// Checks `cues` for a clip of `sound`.
pub(crate) fn check_cues<F: Float>(sound: &ClipSound<F>, cues: &[Beat]) -> Result<(), ClipError> {
    if let SoundKind::Streamed(_, capacity) = &sound.kind
        && cues.len() > capacity.cues
    {
        return Err(ClipError::Cues {
            cues: cues.len(),
            most: capacity.cues,
        });
    }
    match cues.iter().position(|beat| !beat.get().is_finite()) {
        Some(place) => Err(ClipError::Cue { place }),
        None => Ok(()),
    }
}

/// Checks `config` for a clip that plays at `session` along `transport`. `band` is the sinc built
/// last, which is used again if it fits.
pub(crate) fn check_config<F: Float>(
    config: &ClipConfig<F>,
    session: SampleRate,
    transport: &Transport,
    band: Option<&Arc<BandLimit<F>>>,
) -> Result<CheckedConfig<F>, ClipError> {
    if transport.sample_rate() != session {
        return Err(ClipError::TransportRate {
            transport: transport.sample_rate(),
            session,
        });
    }
    let (rate, frames) = (config.sound.sample_rate(), config.sound.frames());
    if rate != session && !config.sound.is_streamed() {
        return Err(ClipError::Rate {
            audio: rate,
            session,
        });
    }
    let layout = match config.layout {
        Some(layout) if layout.frames() != frames => {
            return Err(ClipError::Layout {
                layout: layout.frames(),
                audio: frames,
            });
        }
        Some(layout) => layout,
        None => SampleLayout::new(frames)?,
    };
    let layout = if rate == session {
        layout
    } else {
        rescale_layout(layout, frames_at_rate(frames, rate, session))?
    };
    if matches!(layout.loop_mode(), LoopMode::UntilRelease(_)) {
        return Err(ClipError::UntilRelease);
    }
    if !config.start.get().is_finite() {
        return Err(ClipError::Start);
    }
    check_cues(&config.sound, &config.cues)?;
    if let Some(length) = config.length
        && !(length.get() > 0.0 && length.get().is_finite())
    {
        return Err(ClipError::Length { length });
    }
    if !config.gain.get().is_finite() {
        return Err(ClipError::Gain);
    }
    for fade in [config.fade_in, config.fade_out].into_iter().flatten() {
        let length = fade.length;
        if !(length.get() >= 0.0 && length.get().is_finite()) {
            return Err(ClipError::FadeLength { length });
        }
    }
    if config.fade_out.is_some() && config.length.is_none() {
        return Err(ClipError::FadeOutWithoutEnd);
    }
    let (interpolation, reading) = read_requirements(config.pitch);
    let fastest = fastest_speed(config, transport, reading.speeds)?;
    if let SoundKind::Streamed(_, capacity) = &config.sound.kind
        && fastest > capacity.max_speed.get()
    {
        return Err(ClipError::Capacity {
            speed: fastest,
            most: capacity.max_speed,
        });
    }
    let band = match interpolation {
        ClipInterpolation::Cubic => None,
        ClipInterpolation::Sinc => Some(build_sinc_filter(band, fastest)?),
    };
    Ok(CheckedConfig {
        layout,
        requirements: reading,
        band_limit: band,
    })
}

/// What the processor plays for `config`, with `audio` as what it reads from.
pub(crate) fn prepare_config<F: Float, A>(
    config: &ClipConfig<F>,
    checked: &CheckedConfig<F>,
    audio: A,
    session: SampleRate,
) -> PreparedConfig<F, A> {
    let layout = checked.layout;
    let region = layout.region();
    // Past the loop the old sound goes on to the end of the sample.
    let run_on = match layout.direction() {
        Direction::Forward => region.start..layout.frames(),
        Direction::Reverse => Samples::ZERO..region.end,
    };
    let run_on = layout.with_region(run_on).unwrap_or(layout);
    let first = match layout.direction() {
        Direction::Forward => region.start.get(),
        Direction::Reverse => layout.frames().get() - region.end.get(),
    };
    PreparedConfig {
        audio,
        reader: SampleReader::new(layout),
        reader_to_file_end: SampleReader::new(run_on),
        start: config.start,
        length: config.length,
        map: config.map.clone(),
        region_start_seconds: first as f64 / session.get(),
        band_limit: checked.band_limit.clone(),
        envelope: GainEnvelope::new(config.gain, config.fade_in, config.fade_out, session.get()),
        speeds: checked.requirements.speeds,
        vocoder_read_range: checked.requirements.vocoder_read_range,
    }
}

fn build_sinc_filter<F: Float>(
    built: Option<&Arc<BandLimit<F>>>,
    fastest: f64,
) -> Result<Arc<BandLimit<F>>, ClipError> {
    let (least, most) = SINC_MAX_RATE_RANGE;
    let step = fastest.clamp(least, most).ceil() as u32;
    let max = ReadRate::clamped(f64::from(step.next_power_of_two()));
    if let Some(band) = built.filter(|band| band.max_rate() == max) {
        return Ok(Arc::clone(band));
    }
    let kernel = WindowedSinc::new(1.0, SINC_HALF_WIDTH, CosineWindow::BLACKMAN_HARRIS)
        .expect("a kernel of cutoff 1 and half-width 8");
    Ok(Arc::new(BandLimit::new(&kernel, max)?))
}

/// Returns whether two configs put their clip at another place.
pub(crate) fn is_clip_moved<F: Float>(old: &ClipConfig<F>, new: &ClipConfig<F>) -> bool {
    old.start != new.start || !is_same_time_map(old.map.as_ref(), new.map.as_ref())
}

/// The fastest a segment of `value` reads under `transport`, refusing a segment out of range or
/// short. 1 for a clip with no map.
fn fastest_speed<F: Float>(
    value: &ClipConfig<F>,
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
        match frames.filter(|frames| *frames < MIN_SEGMENT_FRAMES - 1e-6) {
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
