//! Where a clip is in its source at each output frame: a pure function of the transport and the
//! clip, so that what a frame reads does not depend on where blocks are cut.

use crate::check::PreparedConfig;
use crate::processor::TransportRoll;
use crate::value::ClipMap;
use tutti_buffers::Float;
use tutti_dsp_sample::{ReadRate, SampleReader};
use tutti_timeline::tutti_tempo::TempoView;
use tutti_timeline::{Run, TimeAxis, TimeMap, Transport};
use tutti_units::{Beat, BeatDuration, Frame, ReadPosition, Samples, Seconds};

/// The output frames a segment of a time map lasts at the least.
pub(crate) const MIN_SEGMENT_FRAMES: f64 = 64.0;

/// The frames between two places the transport is asked its [`Run`]s from, counted from the roll
/// frame, as the transport's own cuts in a tempo ramp are: the line a frame is read on then does
/// not depend on the block it is in.
const RUN_GRID_FRAMES: u64 = 64;

const COUNTS_PER_FRAME: f64 = ReadPosition::COUNTS_PER_FRAME;

/// Positions closer than this, a thousandth of a source frame, are one: what rounding moves.
const SAME_POSITION_COUNTS: u128 = (COUNTS_PER_FRAME / 1000.0) as u128;

/// A position this close to a whole frame, in frames, is that frame.
const WHOLE_FRAME_TOLERANCE: f64 = 1.0 / 65_536.0;

/// The source frame farthest from 0 that a clip is placed at: whatever a config says, a position
/// counted from it, in whole frames or in parts of one, stays within its integer.
const FARTHEST_SOURCE_FRAME: f64 = (1_u64 << 62) as f64;

/// Factors closer than this are one: what rounding moves.
const GAIN_TOLERANCE: f64 = 1e-6;

/// How far, in frames, a place may fall short of a frame and still be on it.
const FRAME_BOUNDARY_TOLERANCE: f64 = 1e-6;

/// What a clip is at one output frame.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FrameState {
    /// Whether the clip reads its audio here.
    pub(crate) sounds: bool,
    /// Whether it is silent because its segment is out of range or short under the tempo.
    pub(crate) is_speed_refused: bool,
    /// Whether it is silent because the pages it reads, or runs on to, are not in.
    pub(crate) is_not_loaded: bool,
    /// Whether it is a frame to count as missing: not what the song has there, as pages were not
    /// in.
    pub(crate) counts_as_not_loaded: bool,
    /// Whether no tail from before this frame reaches it, so that it and those after it can be
    /// composed anew.
    pub(crate) is_clear_of_tails: bool,
    /// Whether the transport's position jumps onto this frame.
    is_position_jump: bool,
    /// Whether a queued change of the transport takes effect on this frame.
    is_transport_change: bool,
    /// Whether that change starts, stops or moves the transport.
    pub(crate) is_locate: bool,
    /// The segment of the time map in force.
    segment: u32,
    /// The position read, in counts of `2^-32` source frames from the sample's first frame in
    /// the direction of play.
    pub(crate) position: i128,
    /// The counts the position moves by to the next frame.
    pub(crate) step: f64,
    /// The frames from the clip's first frame to this one.
    pub(crate) frames_since_start: i64,
    /// The frames from this one to the clip's end, past any a clip without one reaches.
    pub(crate) frames_until_end: i64,
    /// The factor on what is read: the clip's gain and fades here.
    pub(crate) gain: f64,
}

impl FrameState {
    /// Where the path of this frame is `frames` frames on.
    pub(crate) fn position_after(&self, frames: usize) -> i128 {
        self.position + (self.step * frames as f64).round() as i128
    }

    /// Where the path of this frame was `frames` frames before.
    pub(crate) fn position_before(&self, frames: usize) -> i128 {
        self.position - (self.step * frames as f64).round() as i128
    }

    /// Whether the side starts where its material starts, whose attack a fade would blunt.
    pub(crate) fn is_at_sample_start(&self) -> bool {
        self.sounds && self.position <= SAME_POSITION_COUNTS as i128
    }

    /// Whether `other` sounds as this does.
    pub(crate) fn sounds_same_as(&self, other: &Self) -> bool {
        self.sounds == other.sounds
            && (!self.sounds
                || (self.reads_same_position(other)
                    && (self.gain - other.gain).abs() <= GAIN_TOLERANCE))
    }

    /// Whether the song is on its material's first frame here, whether or not its page is in.
    pub(crate) fn is_on_sample_start(&self) -> bool {
        (self.sounds || self.is_not_loaded) && self.position <= SAME_POSITION_COUNTS as i128
    }

    /// Whether the song has nothing here: the clip does not sound, and not for a missing page.
    pub(crate) fn has_nothing(&self) -> bool {
        !self.sounds && !self.is_not_loaded && self.gain == 0.0
    }

    /// Whether `other` sounds as this does with every page in.
    pub(crate) fn sounds_same_when_loaded_as(&self, other: &Self) -> bool {
        let sounds = self.sounds || self.is_not_loaded;
        sounds == (other.sounds || other.is_not_loaded)
            && (!sounds
                || (self.position.abs_diff(other.position) <= SAME_POSITION_COUNTS
                    && (self.gain - other.gain).abs() <= GAIN_TOLERANCE))
    }

    /// Whether both have the clip sound, or not, at the same place and level, whatever pages
    /// were in for each.
    pub(crate) fn differs_by_pages_alone(&self, other: &Self) -> bool {
        (self.sounds || self.is_not_loaded) == (other.sounds || other.is_not_loaded)
            && self.position.abs_diff(other.position) <= SAME_POSITION_COUNTS
            && (self.gain - other.gain).abs() <= GAIN_TOLERANCE
    }

    /// Whether both read the same place of the source.
    pub(crate) fn reads_same_position(&self, other: &Self) -> bool {
        self.sounds
            && other.sounds
            && self.position.abs_diff(other.position) <= SAME_POSITION_COUNTS
    }

    /// Whether `next`, the frame after this one, is another side: the clip starts or stops
    /// sounding, its map jumps, or the transport jumps and the position with it.
    pub(crate) fn is_jump_to(&self, next: &Self, map: Option<&ClipMap>) -> bool {
        if self.sounds != next.sounds {
            return true;
        }
        if !next.sounds {
            return false;
        }
        let (from, to) = (self.segment as usize, next.segment as usize);
        let mapped = from < to
            && match map {
                Some(ClipMap::Seconds(map)) => (from + 1..=to).any(|i| map.jumps_at(i)),
                Some(ClipMap::Beats(map)) => (from + 1..=to).any(|i| map.jumps_at(i)),
                None => false,
            };
        mapped
            || ((next.is_position_jump || next.is_transport_change)
                && self.position_after(1).abs_diff(next.position) > SAME_POSITION_COUNTS)
    }

    /// The source frames by which a change of the transport that moves nothing on purpose, of its
    /// tempo, meter or loop, takes the path of this frame elsewhere at `next`, the frame after it.
    /// `None` where no such change takes effect.
    #[cfg(feature = "fft")]
    pub(crate) fn source_frames_moved_to(&self, next: &Self) -> Option<f64> {
        let moves = self.sounds
            && next.sounds
            && next.is_transport_change
            && !next.is_locate
            && !next.is_position_jump;
        moves.then(|| (next.position - self.position_after(1)) as f64 / COUNTS_PER_FRAME)
    }
}

/// The first output frame from `at` on at which `clip` may sound, and the transport in force there,
/// its queued changes taken as they come. `None` where it never does.
pub(crate) fn next_sounding_frame<'a, F: Float, A>(
    transport: &'a Transport,
    clip: &PreparedConfig<F, A>,
    at: Frame,
) -> Option<(Frame, &'a Transport)> {
    transport
        .spans(at..Frame::new(u64::MAX))
        .filter(|(_, now)| now.roll_frame().is_some())
        .find_map(|(span, now)| {
            let sounds = next_sounding_frame_without_queued(now, clip, span.start)?;
            (sounds < span.end).then_some((sounds, now))
        })
}

/// The first output frame from `at` on at which `clip` may sound under a rolling `transport` with
/// nothing queued: `at` itself inside its window with its audio not run out, else where playback
/// next gets into the window, at the clip's start or by a loop's wrap onto a beat inside it.
fn next_sounding_frame_without_queued<F: Float, A>(
    transport: &Transport,
    clip: &PreparedConfig<F, A>,
    at: Frame,
) -> Option<Frame> {
    let end = clip.length.map(|length| clip.start + length);
    let inside = |beat: Beat| beat >= clip.start && end.is_none_or(|end| beat < end);
    if inside(transport.position_at(at).beat) && !has_audio_run_out(transport, clip, at) {
        return Some(at);
    }
    let wraps_to = transport
        .loop_region()
        .map(|region| region.start())
        .filter(|&beat| inside(beat));
    [Some(clip.start), wraps_to]
        .into_iter()
        .flatten()
        .filter_map(|beat| transport.next_frame_at(beat, at))
        .min()
}

/// Whether the audio of `clip` has run out at `at` for as long as playback goes on from there: it
/// is past its end on the line that lasts, the only one of a clip without a time map or the last
/// segment of a map that does not turn back.
fn has_audio_run_out<F: Float, A>(
    transport: &Transport,
    clip: &PreparedConfig<F, A>,
    at: Frame,
) -> bool {
    let mut state = [FrameState::default()];
    states_without_queued(transport, Some(clip), at, &mut state, &mut 0);
    let [state] = state;
    let last = match &clip.map {
        None => 0,
        Some(ClipMap::Seconds(map)) => map.segments().len() - 1,
        Some(ClipMap::Beats(map)) => map.segments().len() - 1,
    };
    // A frame the window reaches has some of it left: `until` is 0 where nothing was placed.
    state.frames_until_end > 0
        && !state.sounds
        && !state.is_speed_refused
        && state.segment as usize == last
        && state.step >= 0.0
}

/// The read rate of a path that moves `step` counts a frame.
pub(crate) fn read_rate_of_step(step: f64) -> ReadRate {
    ReadRate::clamped(step.abs() / COUNTS_PER_FRAME)
}

/// The source frames read for each output frame by a segment of `slope` over an axis that moves
/// `per_frame` in a frame.
fn source_frames_per_output_frame(slope: f64, per_frame: f64, sample_rate: f64) -> f64 {
    slope * per_frame * sample_rate
}

/// The output frames segment `index` of `map` lasts under the tempo of `view`, for a clip that
/// starts on `start`; `None` for the last, which has no end.
pub(crate) fn beat_segment_frames(
    view: &mut TempoView<'_>,
    start: Beat,
    map: &TimeMap<Beat>,
    index: usize,
    sample_rate: f64,
) -> Option<f64> {
    let [from, to] = map.segments().get(index..=index + 1)? else {
        return None;
    };
    let seconds =
        view.seconds_at(start + to.start).get() - view.seconds_at(start + from.start).get();
    Some(seconds * sample_rate)
}

/// The segment of `map` at `x`, and its source time and slope there.
fn map_segment_at<A: TimeAxis>(
    map: &TimeMap<A>,
    x: A::Offset,
    hint: &mut usize,
) -> (usize, f64, f64)
where
    A::Slope: tutti_units::Quantity,
{
    let index = map.segment_at(x, hint);
    let segment = map.segments()[index];
    let slope = tutti_units::Quantity::get(segment.slope);
    (index, segment.source_at(x).get(), slope)
}

/// Writes to `states` what `clip` is at each frame from `from` on, under the transport in force
/// there.
pub(crate) fn states_along_transport<F: Float, A>(
    transport: &Transport,
    clip: Option<&PreparedConfig<F, A>>,
    from: Frame,
    states: &mut [FrameState],
    hint: &mut usize,
) {
    let mut prior = transport.at(Frame::new(from.get().saturating_sub(1)));
    let index = |frame: Frame| (frame.get() - from.get()) as usize;
    for (span, now) in transport.spans(from..from + Samples::new(states.len())) {
        let states = &mut states[index(span.start)..index(span.end)];
        states_without_queued(now, clip, span.start, states, hint);
        if !core::ptr::eq(prior, now) {
            states[0].is_transport_change = true;
            states[0].is_locate = TransportRoll::of(prior) != TransportRoll::of(now);
        }
        prior = now;
    }
}

/// [`states_along_transport`] under `transport` as if nothing were queued.
fn states_without_queued<F: Float, A>(
    transport: &Transport,
    clip: Option<&PreparedConfig<F, A>>,
    from: Frame,
    states: &mut [FrameState],
    hint: &mut usize,
) {
    let mut view = transport.tempo_map().view(transport.sample_rate());
    let grid = transport.roll_frame().map_or(0, Frame::get);
    let first = from.get();
    let end = first.saturating_add(states.len() as u64);
    let mut frame = first;
    // Each turn moves `frame` to the next cell.
    while frame < end {
        let next = if frame >= grid {
            grid + ((frame - grid) / RUN_GRID_FRAMES + 1) * RUN_GRID_FRAMES
        } else {
            grid - (grid - frame - 1) / RUN_GRID_FRAMES * RUN_GRID_FRAMES
        };
        let cell = Frame::new(next.saturating_sub(RUN_GRID_FRAMES));
        for run in transport.runs(cell..Frame::new(next)) {
            let frames = run.frames();
            let begin = frames.start.get().max(frame);
            let stop = frames.end.get().min(end);
            if begin >= stop {
                continue;
            }
            let into = &mut states[(begin - first) as usize..(stop - first) as usize];
            let clock = FrameClock {
                start: frames.start.get(),
                start_seconds: run.seconds_at(frames.start).get(),
                seconds_per_frame: run.seconds_per_frame().get(),
                jumped: run.jumped(),
                beats: BeatSource::Run(&run),
            };
            states_on_clock(&mut view, &clock, clip, begin, into, hint);
        }
        frame = next;
    }
}

/// The time of a stretch of frames: from `start`, `base` seconds of the tempo map, moving on by
/// `seconds_per_frame`.
struct FrameClock<'a> {
    start: u64,
    start_seconds: f64,
    seconds_per_frame: f64,
    jumped: bool,
    beats: BeatSource<'a>,
}

/// The beats of a [`FrameClock`]'s frames.
enum BeatSource<'a> {
    /// A run's own.
    Run(&'a Run),
    /// The tempo map's, at the clock's seconds.
    #[cfg(feature = "fft")]
    Tempo,
}

impl FrameClock<'_> {
    /// The beat at `frame` and the beats a frame moves on by.
    #[cfg_attr(
        not(feature = "fft"),
        expect(unused_variables, reason = "a run has its own beats")
    )]
    fn beat_at(&self, view: &mut TempoView<'_>, frame: u64) -> (Beat, f64) {
        match self.beats {
            BeatSource::Run(run) => (run.beat_at(Frame::new(frame)), run.beats_per_frame().get()),
            #[cfg(feature = "fft")]
            BeatSource::Tempo => {
                let seconds =
                    self.start_seconds + (frame - self.start) as f64 * self.seconds_per_frame;
                let beat = view.beat_at_seconds(Seconds::new(seconds));
                (
                    beat,
                    view.tempo_at(beat).get() / 60.0 * self.seconds_per_frame,
                )
            }
        }
    }
}

/// [`states_along_transport`] for the frames of one [`FrameClock`], from `begin`.
fn states_on_clock<F: Float, A>(
    view: &mut TempoView<'_>,
    clock: &FrameClock<'_>,
    clip: Option<&PreparedConfig<F, A>>,
    begin: u64,
    states: &mut [FrameState],
    hint: &mut usize,
) {
    let start = clock.start;
    let jumped = |frame: u64| clock.jumped && frame == start;
    for (i, state) in states.iter_mut().enumerate() {
        *state = FrameState {
            is_position_jump: jumped(begin + i as u64),
            ..FrameState::default()
        };
    }
    let seconds_per_frame = clock.seconds_per_frame;
    // A position that stays is a stopped transport's: a clip sounds only while it rolls.
    let Some(clip) = clip.filter(|_| seconds_per_frame > 0.0) else {
        return;
    };
    let rate = 1.0 / seconds_per_frame;
    let start_seconds = clock.start_seconds;
    // The first frame at or after a time of the tempo map, counted from the first of this stretch.
    let frame_of = |seconds: Seconds| {
        ((seconds.get() - start_seconds) * rate - FRAME_BOUNDARY_TOLERANCE).ceil() as i64
    };
    let opens = frame_of(view.seconds_at(clip.start));
    let closes = clip.length.map_or(i64::MAX, |length| {
        frame_of(view.seconds_at(clip.start + length))
    });
    // The beat of the clip's first frame, which a beat map counts from.
    let origin = matches!(clip.map, Some(ClipMap::Beats(_))).then(|| {
        view.beat_at_seconds(Seconds::new(
            start_seconds + opens as f64 * seconds_per_frame,
        ))
    });
    // The segment last found short or not.
    let mut checked = None;
    for (i, state) in states.iter_mut().enumerate() {
        let frame = begin + i as u64;
        let after = (frame - start) as i64;
        if after < opens || after >= closes {
            continue;
        }
        let elapsed = after.saturating_sub(opens) as f64 * seconds_per_frame;
        let (segment, source, slope, per_frame) = match &clip.map {
            None => (
                0,
                clip.region_start_seconds + elapsed,
                1.0,
                seconds_per_frame,
            ),
            Some(ClipMap::Seconds(map)) => {
                let (index, source, slope) = map_segment_at(map, Seconds::new(elapsed), hint);
                (index, source, slope, seconds_per_frame)
            }
            Some(ClipMap::Beats(map)) => {
                let origin = origin.unwrap_or(clip.start);
                let (beat, per_frame) = clock.beat_at(view, frame);
                let beats = (beat - origin).get().max(0.0);
                let (index, source, slope) = map_segment_at(map, BeatDuration::new(beats), hint);
                let short = match checked {
                    Some((at, short)) if at == index => short,
                    _ => {
                        let short = beat_segment_frames(view, clip.start, map, index, rate)
                            .is_some_and(|frames| {
                                frames < MIN_SEGMENT_FRAMES - FRAME_BOUNDARY_TOLERANCE
                            });
                        checked = Some((index, short));
                        short
                    }
                };
                if short
                    || !clip
                        .can_read_at_speed(source_frames_per_output_frame(slope, per_frame, rate))
                {
                    state.is_speed_refused = true;
                    continue;
                }
                (index, source, slope, per_frame)
            }
        };
        let mut at = source * rate;
        if (at - at.round()).abs() < WHOLE_FRAME_TOLERANCE {
            at = at.round();
        }
        state.frames_since_start = after.saturating_sub(opens);
        state.frames_until_end = closes.saturating_sub(after);
        state.gain = clip
            .envelope
            .factor_at(state.frames_since_start, state.frames_until_end);
        state.segment = segment as u32;
        // Far out is past every sound, and here it leaves room to count from.
        let at = at.clamp(-FARTHEST_SOURCE_FRAME, FARTHEST_SOURCE_FRAME);
        state.position = (at * COUNTS_PER_FRAME).round() as i128;
        state.step = source_frames_per_output_frame(slope, per_frame, rate) * COUNTS_PER_FRAME;
        state.sounds =
            state.position < 0 || !is_past_layout_end(clip.reader.clone(), state.position);
    }
}

/// Writes to `states` what `clip` is at each frame from `from` on of a transport that had just
/// started to play from `beat` at frame 0, without a loop: what a stopped transport's clip is
/// primed by.
#[cfg(feature = "fft")]
pub(crate) fn states_from_beat<F: Float, A>(
    transport: &Transport,
    clip: &PreparedConfig<F, A>,
    beat: Beat,
    from: u64,
    states: &mut [FrameState],
    hint: &mut usize,
) {
    let mut view = transport.tempo_map().view(transport.sample_rate());
    let clock = FrameClock {
        start: 0,
        start_seconds: view.seconds_at(beat).get(),
        seconds_per_frame: 1.0 / transport.sample_rate().get(),
        jumped: false,
        beats: BeatSource::Tempo,
    };
    states_on_clock(&mut view, &clock, Some(clip), from, states, hint);
}

/// The first frame after `at`, a frame of `run`, where `clip` opens or closes or its map goes on
/// to another segment: up to it the clip's position moves on one line. The run's end where there
/// is none.
pub(crate) fn next_path_break<F: Float, A>(
    view: &mut TempoView<'_>,
    run: &Run,
    clip: &PreparedConfig<F, A>,
    at: u64,
) -> u64 {
    let frames = run.frames();
    let (start, end) = (frames.start.get(), frames.end.get());
    let seconds_per_frame = run.seconds_per_frame().get();
    if seconds_per_frame <= 0.0 {
        return end;
    }
    let rate = 1.0 / seconds_per_frame;
    let start_seconds = run.seconds_at(frames.start).get();
    // As `states_on_clock` counts them, from the run's first frame.
    let frame_of = |seconds: Seconds| {
        ((seconds.get() - start_seconds) * rate - FRAME_BOUNDARY_TOLERANCE).ceil() as i64
    };
    let opens = frame_of(view.seconds_at(clip.start));
    let after = (at - start) as i64;
    let cut = |frame: i64| start.saturating_add(u64::try_from(frame).unwrap_or(0));
    if after < opens {
        return cut(opens).min(end);
    }
    let closes = clip
        .length
        .map(|length| frame_of(view.seconds_at(clip.start + length)));
    let elapsed = after.saturating_sub(opens) as f64 * seconds_per_frame;
    // The first segment to start after `at`: rounding can leave the segment in force on the
    // frame its successor starts, one behind.
    let turns = match &clip.map {
        None => None,
        Some(ClipMap::Seconds(map)) => {
            let index = map.segment_at(Seconds::new(elapsed), &mut 0);
            map.segments()
                .iter()
                .skip(index + 1)
                .map(|next| {
                    opens.saturating_add(
                        (next.start.get() * rate - FRAME_BOUNDARY_TOLERANCE).ceil() as i64,
                    )
                })
                .find(|frame| *frame > after)
        }
        Some(ClipMap::Beats(map)) => {
            let origin = view.beat_at_seconds(Seconds::new(
                start_seconds + opens as f64 * seconds_per_frame,
            ));
            let beats = (run.beat_at(Frame::new(at)) - origin).get().max(0.0);
            let index = map.segment_at(BeatDuration::new(beats), &mut 0);
            map.segments()
                .iter()
                .skip(index + 1)
                .map(|next| frame_of(view.seconds_at(origin + next.start)))
                .find(|frame| *frame > after)
        }
    };
    [closes, turns]
        .into_iter()
        .flatten()
        .filter(|frame| *frame > after)
        .map(cut)
        .fold(end, u64::min)
}

/// Whether nothing of `reader`'s layout sounds at `position`, which is not negative.
fn is_past_layout_end(mut reader: SampleReader, position: i128) -> bool {
    reader.locate(ReadPosition::new(
        u64::try_from(position).unwrap_or(u64::MAX),
    ));
    reader.is_ended()
}
