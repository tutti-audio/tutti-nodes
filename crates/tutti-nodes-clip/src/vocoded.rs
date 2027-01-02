//! The renderer of a stretched clip: a phase vocoder over the clip's path.
//!
//! The vocoder's output index 0 is the frame the transport rolled from, so its hop grid, and what
//! it renders, depend on neither the block length nor how long before the roll it was primed.
//! Priming is a cost that is spread, a step a hop or two, and never made up in one block. Where
//! the clip has to sound and the vocoder is not primed for it (a seek, a change of latency or
//! audio, a clip that came late), the source itself is played at unit step from where the path
//! is, which keeps its pitch and its attacks, while the vocoder primes for a frame a few hops
//! on; there the two are crossfaded onto the path. This is ours, not a published method: it is
//! what the transient detector does about an attack, its frames read at unit step, done with no
//! frames.
//!
//! There are two vocoders. A jump of the path that is known far enough ahead, a queued
//! seek, a loop's wrap or a jump of the time map, is primed for by the spare one while the other
//! sounds, and on the frame of the jump they change places. A vocoder reads only its own side of a
//! jump: it goes on along its line past one, which is the side that fades.

use crate::check::PreparedConfig;
use crate::frame_source::FrameSource;
use crate::place::{FrameState, next_sounding_frame, states_along_transport, states_from_beat};
use crate::processor::{
    COMPOSE_AHEAD_FRAMES, ClipRenderer, ComposedBlock, SpliceSide, TransportRoll,
};
use crate::settings::{FASTEST, VocoderSettings, detector_span};
use crate::value::ClipMap;
use core::ops::Range;
use tutti_buffers::{ChannelCount, Float, Planes, PlanesMut};
use tutti_dsp_sample::{Interpolation, PlaybackPosition};
use tutti_dsp_stft::{FftFloat, HopOffset, PlacedVocoder, TransientDetector, Transients};
use tutti_rt_metrics::CounterWriter;
use tutti_timeline::{Playback, Transport};
use tutti_units::{Beat, Frame, Losses, SampleRate, Samples};

const COUNTS_PER_FRAME: f64 = (1u64 << 32) as f64;

/// The last index of a clip's opening that anything is readied for. One farther out, which only a
/// config of a number out of all proportion gives, is never reached, and counting a window or a
/// search from it would overflow.
const FARTHEST_READIED_INDEX: u64 = 1 << 62;

/// The frames placed at once on the way to a synthesis frame's centre.
const PLACE_CHUNK_FRAMES: usize = 65;

/// The line the clip's path was last on where it sounded: what a frame it does not sound at
/// reads by.
#[derive(Clone, Copy, Default)]
struct LinearPath {
    index: i64,
    /// Source frames.
    position: f64,
    /// Source frames a frame.
    step: f64,
}

impl LinearPath {
    fn through(index: i64, state: &FrameState) -> Self {
        Self {
            index,
            position: state.position as f64 / COUNTS_PER_FRAME,
            step: state.step / COUNTS_PER_FRAME,
        }
    }

    fn position_at(&self, index: i64) -> f64 {
        self.position + self.step * (index - self.index) as f64
    }
}

/// What an edge of the grid saw ahead of what was composed, which a silent clip may sleep on.
#[derive(Clone, Copy, PartialEq)]
enum SeenAhead {
    /// The clip was not silent there, or no edge has looked yet.
    NotSilent,
    /// Silence, with where the clip next sounds, if it does.
    Silent {
        sounds_next: Option<(IndexOrigin, i64)>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PrimingStage {
    Idle,
    Priming,
    Primed,
}

/// What the vocoder's indices count from.
#[derive(Clone, Copy, PartialEq)]
enum IndexOrigin {
    /// The roll of a transport that stands on this beat, whenever it comes.
    StoppedAt(Beat),
    /// The frame a transport rolls from, now or by a queued change.
    RollStart(TransportRoll),
}

/// The frames a priming under a unit-step fill takes each hop: more than the one of a priming
/// ahead, since what is skipped or heard twice grows with the unit-step fill.
const FILL_PRIMING_STEPS_PER_HOP: usize = 2;

/// Where the vocoder takes over from a unit-step fill.
#[derive(Clone, Copy)]
enum Takeover {
    /// At this index, which the vocoder is primed or priming for.
    At(i64),
    /// Nowhere as yet: the path jumps too soon, or is silent there. Each block asks again.
    Later,
    /// Nowhere, while the song's loop is shorter than a priming: waiting changes nothing.
    NeverInShortLoop,
}

impl Takeover {
    fn index(self) -> Option<i64> {
        match self {
            Self::At(index) => Some(index),
            Self::Later | Self::NeverInShortLoop => None,
        }
    }
}

/// What the side of the active vocoder sounds with.
#[derive(Clone, Copy)]
enum Voicing {
    /// The vocoder's frames.
    Vocoder,
    /// The vocoder's frames, of a path that was moved where they cannot follow: a unit-step fill
    /// is to take their place.
    MovedVocoder,
    /// The source at unit step, until the vocoder takes over.
    Filling(UnitRateFill),
}

impl Voicing {
    fn fill(self) -> Option<UnitRateFill> {
        match self {
            Self::Filling(fill) => Some(fill),
            Self::Vocoder | Self::MovedVocoder => None,
        }
    }

    fn fill_mut(&mut self) -> Option<&mut UnitRateFill> {
        match self {
            Self::Filling(fill) => Some(fill),
            Self::Vocoder | Self::MovedVocoder => None,
        }
    }

    fn is_path_moved(self) -> bool {
        match self {
            Self::Vocoder => false,
            Self::MovedVocoder => true,
            Self::Filling(fill) => fill.is_path_moved,
        }
    }

    /// Without its fill. A move that is not filled yet stays.
    fn without_fill(self) -> Self {
        if self.is_path_moved() {
            Self::MovedVocoder
        } else {
            Self::Vocoder
        }
    }

    /// The path was moved where the vocoder's frames cannot follow.
    fn move_path(&mut self) {
        match self {
            Self::Vocoder | Self::MovedVocoder => *self = Self::MovedVocoder,
            Self::Filling(fill) => fill.is_path_moved = true,
        }
    }
}

/// The source played at unit step while the vocoder primes. A source is at the session's rate, so
/// a unit step is a source frame a frame, at the source's own pitch.
#[derive(Clone, Copy)]
struct UnitRateFill {
    origin: IndexOrigin,
    /// An index of it and the source frame there, from which it goes on a frame a frame.
    from_index: i64,
    from_frame: i64,
    /// The index after the last it was composed for, and the path's position there.
    composed_end: (i64, i128),
    takeover: Takeover,
    /// The path was moved where the frames of the vocoder that took over cannot follow: another
    /// fill is to start.
    is_path_moved: bool,
    /// The place the source was read from before it was moved to the path's, and the index of the
    /// move: the two are crossfaded over [`COMPOSE_AHEAD_FRAMES`] frames from there.
    previous_place: Option<(i64, i64, i64)>,
    /// The index it started on, where nothing else crossfades onto it: what the vocoder went on to
    /// is faded out over [`COMPOSE_AHEAD_FRAMES`] frames from there.
    fade_out_from: Option<i64>,
    /// The clip was laid elsewhere on the timeline: the source read is placed on the path at once.
    is_placement_changed: bool,
    /// The frame from which it stands where the vocoder would be had its pages come in time: its
    /// frames from there are counted as changed by them.
    late_pages_from: Option<i64>,
}

impl UnitRateFill {
    /// Reads the source from the path's place on, `position` at `index`. It is crossfaded there,
    /// unless the splice does so, as `spliced` says. One in the middle of a crossfade stays where
    /// it is: it is near the path.
    fn move_to_path(&mut self, index: i64, position: i128, spliced: bool) {
        if !spliced {
            let fades = |from: Option<i64>| {
                from.is_some_and(|from| index < from + COMPOSE_AHEAD_FRAMES as i64)
            };
            if fades(self.previous_place.map(|left| left.2)) {
                return;
            }
            self.previous_place = Some((self.from_index, self.from_frame, index));
        }
        (self.from_index, self.from_frame) = (index, (position >> 32) as i64);
    }
}

/// The gain of the side a crossfade goes to, at `at` of one that starts at `from`: linear, the
/// two gains summing to 1, as the splices of the clip are.
fn crossfade_gain(at: i64, from: i64) -> f64 {
    ((at - from) as f64 / COMPOSE_AHEAD_FRAMES as f64).clamp(0.0, 1.0)
}

/// `old` crossfaded to `new`, whose share `gain` is. Past the crossfade it is `new` to the bit: the
/// sum over the difference would round, and by where a call ends it would be made or not.
fn crossfade<F: Float>(old: F, new: F, gain: f64) -> F {
    if gain >= 1.0 {
        return new;
    }
    old + (new - old) * F::from_design(gain)
}

/// The place of one frame of the path, as the clip and the transport give it.
struct ClipPath<'a, F: Float, A> {
    transport: &'a Transport,
    clip: &'a PreparedConfig<F, A>,
    origin: IndexOrigin,
}

// Not derived: a derive would ask `A` to be copied, which the references do not need.
impl<F: Float, A> Clone for ClipPath<'_, F, A> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<F: Float, A> Copy for ClipPath<'_, F, A> {}

impl<F: Float, A> ClipPath<'_, F, A> {
    /// The output frame of `index`, where the anchor is of a roll.
    fn output_frame_of(&self, index: i64) -> Frame {
        let since = match self.origin {
            IndexOrigin::StoppedAt(_) => Frame::ZERO,
            IndexOrigin::RollStart(roll) => roll.since,
        };
        Frame::new(since.get().saturating_add_signed(index))
    }

    /// Writes to `states` the path from `index` on. The path of a roll is nowhere before the roll
    /// and after it.
    fn states_from(&self, index: i64, states: &mut [FrameState], hint: &mut usize) {
        let index = index.max(0) as u64;
        match self.origin {
            IndexOrigin::StoppedAt(beat) => {
                let last = self.transport.at(Frame::new(u64::MAX));
                states_from_beat(last, self.clip, beat, index, states, hint);
            }
            IndexOrigin::RollStart(roll) => {
                let from = Frame::new(roll.since.get().saturating_add(index));
                states_along_transport(self.transport, Some(self.clip), from, states, hint);
                let to = from + Samples::new(states.len());
                for (span, now) in self.transport.spans(from..to) {
                    if TransportRoll::of(now) != Some(roll) {
                        let at = |frame: Frame| (frame.get() - from.get()) as usize;
                        states[at(span.start)..at(span.end)].fill(FrameState::default());
                    }
                }
            }
        }
    }
}

impl<'a, F: Float, A> ClipPath<'a, F, A> {
    /// The queued changes on the indices `span` that the path jumps at, for frames of `grid`: their
    /// length and the hop between them. The path of a transport that stands has none.
    fn queued_jumps<'h>(
        self,
        span: Range<i64>,
        (length, hop): (usize, usize),
        hint: &'h mut usize,
    ) -> impl Iterator<Item = PathJump> + use<'a, 'h, F, A> {
        let since = match self.origin {
            IndexOrigin::StoppedAt(_) => None,
            IndexOrigin::RollStart(roll) => Some(roll.since.get() as i64),
        };
        let frames =
            self.output_frame_of(span.start - 1)..self.output_frame_of(span.end.max(span.start));
        let changes = self.transport.spans(frames).skip(1);
        changes.filter_map(move |(change, _)| {
            let at = change.start.get() as i64 - since?;
            let mut sides = [FrameState::default(); 2];
            self.states_from(at - 1, &mut sides, hint);
            let [prior, next] = &sides;
            let map = self.clip.map.as_ref();
            let jumps = prior.sounds && next.sounds && is_other_side(prior, next, map, length, hop);
            jumps.then_some(PathJump {
                first_index: at,
                states: sides,
            })
        })
    }
}

pub(crate) struct VocoderRenderer<F: Float + FftFloat> {
    channels: ChannelCount,
    vocoders: [PrimableVocoder<F>; 2],
    /// The vocoder whose side sounds, or is primed to.
    active_vocoder_index: usize,
    /// The output frame the other vocoder was switched away from at: it has the frames before it,
    /// which may be composed again.
    switched_at: Option<Frame>,
    /// The index of the jump ahead that the other vocoder is primed for.
    primed_jump_index: Option<i64>,
    /// None until the path is looked along again: at the start, and after a change.
    jump_search: Option<JumpSearch>,
    /// A publication that no edge of the grid has seen yet, and what the last edge answered.
    has_unseen_publication: bool,
    is_ready_at_edge: bool,
    /// What the last edge of the grid saw ahead of what was composed.
    seen_ahead: SeenAhead,
    /// The frames ahead of what is composed that a jump is looked for.
    search_ahead_frames: u64,
    length: usize,
    hop: usize,
    /// The frames from a hop edge of the node to its own.
    hop_offset_frames: u64,
    /// The frames from a fill's start to where the vocoder takes over.
    fill_frames: i64,
    voicing: Voicing,
    /// The positions a unit-step fill reads, and the frames of the place it was moved from.
    fill_positions: Box<[PlaybackPosition]>,
    previous_place_buffer: Box<[F]>,
    /// The frames a vocoder went on to under the start of a unit-step fill.
    fade_out_buffer: Box<[F]>,
    /// Of the path the search looks along.
    hint: usize,
    unprepared_starts: CounterWriter<Losses>,
}

/// Whether the transients of `clip` are looked for.
fn has_transient_detector<F: Float, A>(clip: &PreparedConfig<F, A>) -> bool {
    clip.vocoder_read_range
        .is_some_and(|read_range| read_range.has_transient_detector)
}

/// Whether frames `hop` apart, of `length` frames, follow a path moved under them by `moved` source
/// frames, at a speed of `step` since: whether the next one's step is at most a window and a frame
/// forward, and goes back no further than a hop, which is waited out.
fn can_follow_move(moved: f64, step: f64, length: usize, hop: usize) -> bool {
    let next = moved + step * hop as f64;
    // A frame of room for the rounding of both positions.
    next <= (length + 2) as f64 && next >= -(hop as f64)
}

/// Whether `next`, the frame after `prior`, is another side for frames `hop` apart of `length`
/// frames: another roll, or a jump of the position. A queued change of the tempo, the meter or the
/// loop that moves it by little is followed.
fn is_other_side(
    prior: &FrameState,
    next: &FrameState,
    map: Option<&ClipMap>,
    length: usize,
    hop: usize,
) -> bool {
    let followed = || {
        prior
            .source_frames_moved_to(next)
            .is_some_and(|moved| can_follow_move(moved, next.step / COUNTS_PER_FRAME, length, hop))
    };
    (prior.sounds && next.sounds && next.is_locate) || (prior.is_jump_to(next, map) && !followed())
}

/// Whether the position, on `line` with `prior` the frame before, jumps onto `state` at `index`,
/// for frames `hop` apart of `length` frames.
fn jumps_off_line(
    prior: &FrameState,
    linear: &LinearPath,
    state: &FrameState,
    index: i64,
    map: Option<&ClipMap>,
    (length, hop): (usize, usize),
) -> bool {
    state.sounds
        && if prior.sounds {
            is_other_side(prior, state, map, length, hop)
        } else {
            (state.position as f64 / COUNTS_PER_FRAME - linear.position_at(index)).abs() > 1.0
        }
}

/// A jump a vocoder's path comes to.
#[derive(Clone, Copy)]
struct PathJump {
    /// The first index of the new side.
    first_index: i64,
    /// The states of the path before it and on it.
    states: [FrameState; 2],
}

/// The path looked along for where it next jumps, ahead of the frames.
#[derive(Clone, Copy)]
struct JumpSearch {
    /// The path it looks along.
    origin: IndexOrigin,
    /// The last index looked at, the state there and the line it is on.
    looked_to: i64,
    last_state: FrameState,
    last_path: LinearPath,
    /// Whether it has sounded on the way: the clip's first sound is no jump, and the vocoder that
    /// waits for it is primed there.
    has_sounded: bool,
    /// The index of the jump found.
    jump_index: Option<i64>,
}

/// The chunks the path is looked along in a block beside those the block itself moves on by: what
/// is ahead is reached over a few blocks, at a small cost in each.
const SEARCH_CHUNKS_PER_BLOCK: usize = 4;

/// Whether the time map of `clip` has more than one segment, between which it may jump.
fn has_several_segments<F: Float, A>(clip: &PreparedConfig<F, A>) -> bool {
    match &clip.map {
        None => false,
        Some(ClipMap::Seconds(map)) => map.segments().len() > 1,
        Some(ClipMap::Beats(map)) => map.segments().len() > 1,
    }
}

/// The clip and the source a frame of the vocoder is made from.
struct PathReader<'a, 'm, F: Float, M: FrameSource<F>> {
    frame_source: &'m mut M,
    path: ClipPath<'a, F, M::Audio>,
}

/// Reads the source frames from `from` on into `out`, `frames` a channel. Every page of them is
/// in: the clip waits for all that its vocoder reads before it has it read.
fn read_window<F: Float, M: FrameSource<F>>(
    source: &mut PathReader<'_, '_, F, M>,
    from: i64,
    positions: &mut [PlaybackPosition],
    missing: &mut [bool],
    channels: ChannelCount,
    out: &mut [F],
) {
    let frames = out.len() / channels.count();
    let positions = &mut positions[..=frames];
    for (i, position) in positions.iter_mut().enumerate() {
        *position = PlaybackPosition::new(i128::from(from.saturating_add(i as i64)) << 32);
    }
    let clip = source.path.clip;
    let done = PlanesMut::new(out, channels).is_ok_and(|mut planes| {
        source.frame_source.read_along(
            &clip.audio,
            &clip.reader,
            Interpolation::CubicHermite,
            positions,
            &mut planes,
            &mut missing[..frames],
        )
    });
    if !done {
        out.fill(F::ZERO);
    }
    debug_assert!(done, "a vocoder read from {from} without its pages");
}

/// One vocoder and what it has made. A clip has two, so that the one is primed for where the
/// position jumps to while the other sounds where it is.
struct PrimableVocoder<F: Float + FftFloat> {
    channels: ChannelCount,
    vocoder: PlacedVocoder<F>,
    detector: TransientDetector<F>,
    length: usize,
    hop: usize,
    /// The most turns the loop of a render takes: what the geometry gives. A loop that stops
    /// there leaves silence for the frames it did not make.
    max_frames_per_render: usize,
    origin: IndexOrigin,
    stage: PrimingStage,
    /// The vocoder's output, planar at a stride of `capacity`: the frames `low..high` by index.
    output_ring: Box<[F]>,
    capacity: usize,
    ring_start: i64,
    ring_end: i64,
    /// Where the priming in hand starts, and the source position there.
    first_index: i64,
    first_position: i128,
    /// The index the path has been walked to, the state there and the line it is on.
    walked_index: i64,
    walked_state: FrameState,
    walked_path: LinearPath,
    /// The index at which the path was seen to jump from that line.
    next_jump: Option<PathJump>,
    /// The position stated for the last frame.
    last_stated_position: Option<i64>,
    /// The source frames changes have moved the path under the clip by, past what the frames
    /// placed so far have taken: the next frame's step is that much longer, or shorter.
    unplaced_drift: f64,
    /// The source frame the detector has read up to, the one a priming reads it to, and a place
    /// ahead of the frames with the position there.
    detector_read_to: i64,
    priming_detector_target: i64,
    detector_checked_point: (i64, i64),
    keeps_transients: bool,
    /// Detector steps this priming needs: 0 but for one that a unit-step fill started, looking
    /// for transients. [`prime_fill`](VocoderRenderer::prime_fill) spreads those over the fill.
    priming_scan_steps: usize,
    /// Whether its priming has waited for pages.
    has_waited_for_pages: bool,
    window_buffer: Box<[F]>,
    positions: Box<[PlaybackPosition]>,
    missing: Box<[bool]>,
    states: Box<[FrameState]>,
    hint: usize,
}

impl<F: Float + FftFloat> PrimableVocoder<F> {
    fn new(
        channels: ChannelCount,
        settings: &VocoderSettings,
        rate: SampleRate,
        offset: HopOffset,
    ) -> Self {
        let geometry = settings.geometry_at(rate);
        let length = geometry.geometry().length().get();
        let hop = geometry.geometry().hop().get();
        let capacity = (2 * COMPOSE_AHEAD_FRAMES + 2 * hop).next_power_of_two();
        let width = channels.count();
        let zeros = |frames: usize| vec![F::ZERO; width * frames].into_boxed_slice();
        // A render is at most a margin past what is made and [`COMPOSE_AHEAD_FRAMES`] long, and the
        // frames that lie over its first output, which finish none of it, are a window of hops.
        let margin = length + 2 * hop;
        Self {
            channels,
            vocoder: PlacedVocoder::new(channels, geometry, offset),
            detector: TransientDetector::new(channels, geometry),
            length,
            hop,
            max_frames_per_render: (margin + COMPOSE_AHEAD_FRAMES + length) / hop + 2,
            origin: IndexOrigin::StoppedAt(Beat::default()),
            stage: PrimingStage::Idle,
            output_ring: zeros(capacity),
            capacity,
            ring_start: 0,
            ring_end: 0,
            first_index: 0,
            first_position: 0,
            walked_index: 0,
            walked_state: FrameState::default(),
            walked_path: LinearPath::default(),
            next_jump: None,
            last_stated_position: None,
            unplaced_drift: 0.0,
            detector_read_to: 0,
            priming_detector_target: 0,
            detector_checked_point: (0, 0),
            keeps_transients: true,
            priming_scan_steps: 0,
            has_waited_for_pages: false,
            window_buffer: zeros(length),
            positions: vec![PlaybackPosition::default(); length + 1].into_boxed_slice(),
            missing: vec![false; length].into_boxed_slice(),
            states: vec![FrameState::default(); PLACE_CHUNK_FRAMES].into_boxed_slice(),
            hint: 0,
        }
    }

    /// The signal past a frame's position and the output past its centre that transients are
    /// given within.
    fn transient_margin(&self) -> i64 {
        (self.length + 2 * self.hop) as i64
    }

    /// The place of frame `index`, and the source position there: the line's, where the clip
    /// does not sound, and before the frame this vocoder started on or from a jump it saw on, where
    /// the path is on another side of a jump.
    fn position_and_step_at<A>(&mut self, path: ClipPath<'_, F, A>, index: i64) -> (f64, f64) {
        let mut state = [FrameState::default()];
        path.states_from(index, &mut state, &mut self.hint);
        let [state] = state;
        let other = index < self.first_index || self.is_past_jump(index);
        if state.sounds && index >= 0 && !other {
            (
                state.position as f64 / COUNTS_PER_FRAME,
                state.step / COUNTS_PER_FRAME,
            )
        } else {
            (self.walked_path.position_at(index), self.walked_path.step)
        }
    }

    /// Whether the clip sounds at frame `index`.
    fn sounds_at<A>(&mut self, path: ClipPath<'_, F, A>, index: i64) -> bool {
        let mut state = [FrameState::default()];
        path.states_from(index, &mut state, &mut self.hint);
        state[0].sounds
    }

    /// Starts a priming whose first output is at `index`, looking for transients if `looks`.
    /// Whether the clip sounds there.
    fn start_priming<A>(&mut self, path: ClipPath<'_, F, A>, index: i64, looks: bool) -> bool {
        let mut state = [FrameState::default()];
        path.states_from(index, &mut state, &mut self.hint);
        let [state] = state;
        self.stage = PrimingStage::Idle;
        if !state.sounds {
            return false;
        }
        self.origin = path.origin;
        self.stage = PrimingStage::Priming;
        (self.first_index, self.first_position) = (index, state.position);
        (self.ring_start, self.ring_end) = (index, index);
        (self.walked_index, self.walked_state, self.walked_path) =
            (index, state, LinearPath::through(index, &state));
        (
            self.last_stated_position,
            self.next_jump,
            self.unplaced_drift,
        ) = (None, None, 0.0);
        self.has_waited_for_pages = false;
        self.vocoder.start(index);
        self.set_transients(looks && has_transient_detector(path.clip));
        // The detector reads to what the last frame of the priming asks for before any runs.
        let length = self.length as i64;
        let from = self.walked_path.position_at(index - length) - (self.length + self.hop) as f64;
        self.restart_detector(from.floor() as i64);
        let last = index + COMPOSE_AHEAD_FRAMES as i64 + length / 2;
        // A map that jumps in what the priming reads is not followed there: the detector reads no
        // further than the fastest speed takes it.
        let furthest = self.detector_read_to + detector_span(self.length, self.hop, FASTEST) as i64;
        self.priming_detector_target = self.detector_target_for(path, last).min(furthest);
        self.priming_scan_steps = 0;
        true
    }

    /// Starts the priming under a unit-step fill, for a takeover at `index`, as
    /// [`start_priming`](Self::start_priming) does. It looks for transients, if it may, below speed
    /// 1 only: the detector reads source frames, so that at a higher speed a fill has too little
    /// time for it without a call that takes far longer.
    fn start_fill_priming<A>(
        &mut self,
        path: ClipPath<'_, F, A>,
        index: i64,
        may_look: bool,
    ) -> bool {
        let mut state = [FrameState::default()];
        path.states_from(index, &mut state, &mut self.hint);
        let [state] = state;
        let speed = LinearPath::through(index, &state).step.abs();
        let sounds = self.start_priming(path, index, may_look && speed < 1.0);
        if sounds && self.keeps_transients {
            let span = (self.priming_detector_target - self.detector_read_to).max(0) as usize;
            self.priming_scan_steps =
                span.div_ceil(Self::hops_per_step(self.walked_path.step) * self.hop);
        }
        sounds
    }

    /// Has the vocoder keep transients, or not.
    fn set_transients(&mut self, transients: bool) {
        self.keeps_transients = transients;
        self.vocoder.set_transients(if transients {
            Transients::Preserve
        } else {
            Transients::Off
        });
    }

    fn restart_detector(&mut self, from: i64) {
        self.detector.start(from);
        self.detector_read_to = from;
    }

    /// The source frame the detector reads to before the frame centred on `centre` runs.
    fn detector_target_for<A>(&mut self, path: ClipPath<'_, F, A>, centre: i64) -> i64 {
        let margin = self.transient_margin();
        if self.next_jump.is_none() {
            self.find_next_jump(path, self.walked_index, centre + margin);
        }
        let (here, _) = self.position_and_step_at(path, centre);
        let (there, _) = self.position_and_step_at(path, centre + margin);
        self.detector_checked_point = (centre + margin, there.round() as i64);
        let need = there.max(here + margin as f64) + 2.0 * self.hop as f64;
        need.ceil() as i64
    }

    /// The hops the detector reads in one step, at a speed of `step`.
    fn hops_per_step(step: f64) -> usize {
        2 * (step.abs().ceil() as usize).clamp(1, FASTEST)
    }

    /// Reads the detector toward `need`, a step of hops at most, and gives the vocoder what it
    /// finds. Whether it got there.
    fn scan_transients<M: FrameSource<F>>(
        &mut self,
        source: &mut PathReader<'_, '_, F, M>,
        need: i64,
    ) -> bool {
        if !self.keeps_transients {
            return true;
        }
        let centre = self
            .vocoder
            .next_frame()
            .map_or(self.walked_index, |frame| frame.centre());
        let (hop, width) = (self.hop, self.channels.count());
        for _ in 0..Self::hops_per_step(self.walked_path.step) {
            if self.detector_read_to >= need {
                break;
            }
            let block = &mut self.window_buffer[..width * hop];
            read_window(
                source,
                self.detector_read_to,
                &mut self.positions,
                &mut self.missing,
                self.channels,
                block,
            );
            self.detector_read_to += hop as i64;
            let mut done = 0;
            // A call reads at least a frame of what it is given, so a hop of calls reads it all.
            for _ in 0..hop {
                if done == hop {
                    break;
                }
                let rest = Planes::with_stride(
                    &self.window_buffer[done..width * hop],
                    self.channels,
                    Samples::new(hop - done),
                    Samples::new(hop),
                );
                let Some(found) = rest.ok().and_then(|rest| self.detector.scan(rest).ok()) else {
                    break;
                };
                done += found.consumed.get();
                if let Some(onset) = found.onset {
                    let output = self.index_of_source_frame(source.path, centre, onset);
                    // One too late, too close or past the room is read as ordinary sound.
                    let _ = self.vocoder.transient(output, onset);
                }
            }
        }
        self.detector_read_to >= need
    }

    /// The index at which the path reaches the source frame `onset`, looked for from `near`.
    fn index_of_source_frame<A>(&mut self, path: ClipPath<'_, F, A>, near: i64, onset: i64) -> i64 {
        let mut index = near;
        for _ in 0..3 {
            let (position, step) = self.position_and_step_at(path, index);
            if step.abs() < 1e-3 {
                break;
            }
            index += ((onset as f64 - position) / step).round() as i64;
        }
        index
    }

    /// Whether `index` is on the new side of the jump the path comes to.
    fn is_past_jump(&self, index: i64) -> bool {
        self.next_jump.is_some_and(|jump| index >= jump.first_index)
    }

    /// Takes a change that moved the path under the clip by `moved` source frames, at a speed of
    /// `step` since. Whether the frames can still follow it, with all that has moved since the last
    /// was placed: one they cannot is not counted in.
    fn try_follow_move(&mut self, moved: f64, step: f64) -> bool {
        let drift = self.unplaced_drift + moved;
        let followed = can_follow_move(drift, step, self.length, self.hop);
        if followed {
            self.unplaced_drift = drift;
        }
        followed
    }

    /// Looks for the first queued change after index `from`, as far as `to`, that the path jumps
    /// at.
    fn find_next_jump<A>(&mut self, path: ClipPath<'_, F, A>, from: i64, to: i64) {
        let grid = (self.length, self.hop);
        let from = from.max(self.first_index);
        self.next_jump = path
            .queued_jumps(from + 1..to + 1, grid, &mut self.hint)
            .next();
    }

    /// Looks again for the jump the path comes to, after a change from index `from` on. One whose
    /// two sides are what they were is kept.
    fn refresh_next_jump<A>(&mut self, path: ClipPath<'_, F, A>, from: i64) {
        if let Some(jump) = self.next_jump {
            let mut sides = [FrameState::default(); 2];
            path.states_from(jump.first_index - 1, &mut sides, &mut self.hint);
            let same = |(now, then): (&FrameState, &FrameState)| now.sounds_same_as(then);
            if sides.iter().zip(&jump.states).all(same) {
                // One queued before it comes first.
                let to = jump.first_index - 1;
                self.find_next_jump(path, from, to);
                self.next_jump = self.next_jump.or(Some(jump));
                return;
            }
        }
        // As far as the path was walked, and as the detector was told of it.
        let to = self.detector_checked_point.0.max(self.walked_index + 1);
        self.find_next_jump(path, from, to);
        // The walk goes on from what the path is now where it got to, if that is no new side.
        if self.is_past_jump(self.walked_index) {
            return;
        }
        let mut state = [FrameState::default()];
        path.states_from(self.walked_index, &mut state, &mut self.hint);
        [self.walked_state] = state;
        if self.walked_state.sounds {
            self.walked_path = LinearPath::through(self.walked_index, &self.walked_state);
        }
    }

    /// Walks the path to `centre`. A jump on the way is not taken: from there the line runs on,
    /// which is the old side of it, and `jump` says where.
    fn walk_to<A>(&mut self, path: ClipPath<'_, F, A>, centre: i64) {
        let map = path.clip.map.as_ref();
        // Bounded by the hop: a start leaves `walked_index` at the first output, before which the
        // first centres lie, and every frame after takes the centre a hop on, whatever index a
        // render asks for ([`goes_on`](Self::goes_on) lets it run a margin of frames to it).
        loop {
            let end = self
                .next_jump
                .map_or(centre, |jump| centre.min(jump.first_index - 1));
            if self.walked_index >= end {
                return;
            }
            let len = ((end - self.walked_index) as usize).min(PLACE_CHUNK_FRAMES - 1);
            path.states_from(
                self.walked_index + 1,
                &mut self.states[..len],
                &mut self.hint,
            );
            for k in 0..len {
                let state = self.states[k];
                let index = self.walked_index + 1 + k as i64;
                let grid = (self.length, self.hop);
                let step = state.step / COUNTS_PER_FRAME;
                let moved = self.walked_state.source_frames_moved_to(&state);
                if jumps_off_line(
                    &self.walked_state,
                    &self.walked_path,
                    &state,
                    index,
                    map,
                    grid,
                ) || moved.is_some_and(|moved| !self.try_follow_move(moved, step))
                {
                    self.next_jump = Some(PathJump {
                        first_index: index,
                        states: [self.walked_state, state],
                    });
                    self.walked_index = index - 1;
                    return;
                }
                if state.sounds {
                    self.walked_path = LinearPath::through(index, &state);
                }
                self.walked_state = state;
            }
            self.walked_index += len as i64;
        }
    }

    /// Runs the next synthesis frame and takes what it finishes.
    fn synthesize_frame<M: FrameSource<F>>(&mut self, source: &mut PathReader<'_, '_, F, M>) {
        let half = (self.length / 2) as i64;
        let Some(centre) = self.vocoder.next_frame().map(|frame| frame.centre()) else {
            self.collect_output();
            return;
        };
        self.walk_to(source.path, centre);
        let path = self.walked_path.position_at(centre).round() as i64;
        // A path behind what was stated is waited for. One more than a window and a frame past
        // it cannot be stated: changes that take it there are filled at unit step.
        let position = self
            .last_stated_position
            .map_or(path, |last| path.clamp(last, last + self.length as i64 + 1));
        self.unplaced_drift = (path - position) as f64;
        self.last_stated_position = Some(position);
        if self.stage == PrimingStage::Primed && self.keeps_transients {
            let need = self.detector_target_for(source.path, centre);
            self.scan_transients(source, need);
        }
        let Some(frame) = self.vocoder.next_frame() else {
            return;
        };
        // Not refused: the position is at or past the last one, and no more than a window and a
        // frame past it.
        let Ok(placed) = frame.at(position) else {
            return;
        };
        let from = placed.position() - half;
        read_window(
            source,
            from,
            &mut self.positions,
            &mut self.missing,
            self.channels,
            &mut self.window_buffer,
        );
        if let Ok(planes) = Planes::new(&self.window_buffer, self.channels) {
            // The window is of the vocoder's width and length.
            let _ = placed.analyse(planes);
        }
        self.collect_output();
    }

    /// Takes the finished output into the ring.
    fn collect_output(&mut self) {
        let stride = self.capacity;
        // What is ready is under a ring, so it is read in two pieces at most, where it wraps.
        for _ in 0..2 {
            let at = self.ring_end.rem_euclid(stride as i64) as usize;
            let room = (stride - at).min(self.vocoder.ready().get());
            if room == 0 {
                break;
            }
            let out = PlanesMut::with_stride(
                &mut self.output_ring[at..],
                self.channels,
                Samples::new(room),
                Samples::new(stride),
            );
            let Some(read) = out.ok().and_then(|out| self.vocoder.read(out).ok()) else {
                break;
            };
            self.ring_end += read.get() as i64;
        }
        self.ring_start = self.ring_start.max(self.ring_end - stride as i64);
    }

    /// One step of a priming: a step of the detector's hops, or a frame.
    fn priming_step<M: FrameSource<F>>(&mut self, source: &mut PathReader<'_, '_, F, M>) {
        if self.stage != PrimingStage::Priming {
            return;
        }
        if self.keeps_transients && self.detector_read_to < self.priming_detector_target {
            self.scan_transients(source, self.priming_detector_target);
            return;
        }
        self.synthesize_frame(source);
        if self.ring_end - self.first_index >= COMPOSE_AHEAD_FRAMES as i64 {
            self.stage = PrimingStage::Primed;
        }
    }

    /// Whether the pages of the priming in hand are in, noting where they are not.
    fn has_loaded_priming_pages<M: FrameSource<F>>(
        &mut self,
        frame_source: &mut M,
        clip: &PreparedConfig<F, M::Audio>,
    ) -> bool {
        let rate = self.walked_path.step.abs();
        let has = frame_source.has_priming_pages(clip, self.first_position, rate);
        self.has_waited_for_pages |= !has;
        has
    }

    /// Takes `steps` steps of a priming ahead, which waits for its pages.
    fn prime_steps<M: FrameSource<F>>(
        &mut self,
        frame_source: &mut M,
        path: ClipPath<'_, F, M::Audio>,
        steps: u64,
    ) {
        if self.stage != PrimingStage::Priming
            || !self.has_loaded_priming_pages(frame_source, path.clip)
        {
            return;
        }
        let mut source = PathReader { frame_source, path };
        for _ in 0..steps {
            self.priming_step(&mut source);
        }
    }

    /// Whether the output from `index` on, of the path at `position` there, is what the vocoder
    /// has or goes on to.
    fn can_continue_at(&self, origin: IndexOrigin, index: i64, position: i128) -> bool {
        let near = |from: i64, to: i64| (from..=to).contains(&index);
        let as_primed = index != self.first_index
            || (position - self.first_position).unsigned_abs() < (1u128 << 32);
        match (self.origin, origin) {
            // Primed for a roll that has now come: nothing of it has been heard.
            (IndexOrigin::StoppedAt(_), IndexOrigin::RollStart(_)) => {
                index == self.first_index && as_primed
            }
            (was, now) => {
                was == now
                    && near(self.ring_start, self.ring_end + self.transient_margin())
                    && (self.stage != PrimingStage::Priming || as_primed)
            }
        }
    }

    /// Writes to `out` the [`COMPOSE_AHEAD_FRAMES`] frames from `index` on that the vocoder goes on
    /// to on the path it was on. Whether it was sounding there.
    fn continue_old_output<M: FrameSource<F>>(
        &mut self,
        source: &mut PathReader<'_, '_, F, M>,
        index: i64,
        out: &mut [F],
    ) -> bool {
        let sounded = self.stage == PrimingStage::Primed
            && self.origin == source.path.origin
            && self.first_index < index
            && (self.ring_start..=self.ring_end).contains(&index);
        if !sounded {
            return false;
        }
        self.synthesize_until(source, index + COMPOSE_AHEAD_FRAMES as i64);
        for (c, plane) in out
            .as_chunks_mut::<COMPOSE_AHEAD_FRAMES>()
            .0
            .iter_mut()
            .enumerate()
        {
            let ring = &self.output_ring[c * self.capacity..(c + 1) * self.capacity];
            for (k, sample) in plane.iter_mut().enumerate() {
                let at = index + k as i64;
                *sample = if (self.ring_start..self.ring_end).contains(&at) {
                    ring[at.rem_euclid(self.capacity as i64) as usize]
                } else {
                    F::ZERO
                };
            }
        }
        true
    }

    /// Runs frames until what is made reaches `end`.
    fn synthesize_until<M: FrameSource<F>>(
        &mut self,
        source: &mut PathReader<'_, '_, F, M>,
        end: i64,
    ) {
        // Each turn finishes a hop, but for the first few after a start.
        for _ in 0..self.max_frames_per_render {
            if self.ring_end >= end {
                break;
            }
            self.synthesize_frame(source);
        }
    }

    /// Forgets the transients ahead where a change moved the path they were given for, though not
    /// what is read now: the detector looks again.
    fn recheck_transients<A>(&mut self, transport: &Transport, clip: &PreparedConfig<F, A>) {
        if self.stage != PrimingStage::Primed {
            return;
        }
        if has_transient_detector(clip) != self.keeps_transients {
            self.keeps_transients = has_transient_detector(clip);
            self.vocoder.set_transients(if self.keeps_transients {
                Transients::Preserve
            } else {
                Transients::Off
            });
            if let Some(stated) = self.last_stated_position.filter(|_| self.keeps_transients) {
                self.restart_detector(stated - (self.length + self.hop) as i64);
            }
            return;
        }
        if !self.keeps_transients {
            return;
        }
        let path = ClipPath {
            transport,
            clip,
            origin: self.origin,
        };
        let (index, then) = self.detector_checked_point;
        let (now, _) = self.position_and_step_at(path, index);
        if (now.round() as i64 - then).abs() > 1 {
            self.vocoder.set_transients(Transients::Off);
            self.vocoder.set_transients(Transients::Preserve);
            if let Some(stated) = self.last_stated_position {
                self.restart_detector(stated - (self.length + self.hop) as i64);
            }
            self.detector_checked_point = (index, now.round() as i64);
        }
    }
}

impl<F: Float + FftFloat> VocoderRenderer<F> {
    pub(crate) fn new(
        channels: ChannelCount,
        settings: &VocoderSettings,
        rate: SampleRate,
        offset: HopOffset,
        unprepared_starts: CounterWriter<Losses>,
    ) -> Self {
        let geometry = settings.geometry_at(rate);
        let length = geometry.geometry().length().get();
        let hop = geometry.geometry().hop().get();
        // The frames over the first output composed ahead, `FILL_PRIMING_STEPS_PER_HOP` a hop.
        let over = (length + COMPOSE_AHEAD_FRAMES - 2) / hop + 1;
        let primable = || PrimableVocoder::new(channels, settings, rate, offset);
        Self {
            channels,
            vocoders: [primable(), primable()],
            active_vocoder_index: 0,
            switched_at: None,
            primed_jump_index: None,
            jump_search: None,
            has_unseen_publication: false,
            is_ready_at_edge: false,
            seen_ahead: SeenAhead::NotSilent,
            search_ahead_frames: settings.read_range(true).priming_frames as u64 + 2 * hop as u64,
            hint: 0,
            length,
            hop,
            hop_offset_frames: offset.frames(Samples::new(hop)).get() as u64,
            fill_frames: (over.div_ceil(FILL_PRIMING_STEPS_PER_HOP) * hop) as i64,
            voicing: Voicing::Vocoder,
            fill_positions: vec![PlaybackPosition::default(); COMPOSE_AHEAD_FRAMES + 1]
                .into_boxed_slice(),
            previous_place_buffer: vec![F::ZERO; COMPOSE_AHEAD_FRAMES * channels.count()]
                .into_boxed_slice(),
            fade_out_buffer: vec![F::ZERO; COMPOSE_AHEAD_FRAMES * channels.count()]
                .into_boxed_slice(),
            unprepared_starts,
        }
    }

    fn active_vocoder(&mut self) -> &mut PrimableVocoder<F> {
        &mut self.vocoders[self.active_vocoder_index]
    }

    fn spare_vocoder(&mut self) -> &mut PrimableVocoder<F> {
        &mut self.vocoders[self.active_vocoder_index ^ 1]
    }

    /// Forgets both vocoders and what they were for.
    fn reset(&mut self) {
        for primable in &mut self.vocoders {
            primable.stage = PrimingStage::Idle;
        }
        (self.switched_at, self.primed_jump_index) = (None, None);
        (self.voicing, self.jump_search) = (Voicing::Vocoder, None);
        (self.has_unseen_publication, self.is_ready_at_edge) = (false, false);
        self.seen_ahead = SeenAhead::NotSilent;
    }

    /// Where the spare is primed for the jump onto `index`, the output frame `frame`, where the
    /// path of `origin` reads `position`, it takes over from there.
    fn switch_to_primed(&mut self, origin: IndexOrigin, index: i64, frame: Frame, position: i128) {
        if self.primed_jump_index != Some(index) {
            return;
        }
        let spare = self.spare_vocoder();
        if spare.stage == PrimingStage::Primed
            && spare.origin == origin
            && spare.first_index == index
            && (position - spare.first_position).unsigned_abs() < (1u128 << 32)
        {
            self.active_vocoder_index ^= 1;
            self.switched_at = Some(frame);
            (self.primed_jump_index, self.voicing) = (None, Voicing::Vocoder);
        }
    }

    /// Bridges from `index`, where the path reads source frame `position`, and primes for where
    /// the vocoder takes over.
    fn start_fill<A>(&mut self, path: ClipPath<'_, F, A>, index: i64, position: i128) {
        // The vocoder that was to sound here, the active one or the spare primed for this jump,
        // waits for its pages still.
        let jumped_to = (self.primed_jump_index == Some(index)).then_some(1);
        let is_fill_for_late_pages =
            [Some(0), jumped_to]
                .into_iter()
                .flatten()
                .any(|other: usize| {
                    let vocoder = &self.vocoders[self.active_vocoder_index ^ other];
                    vocoder.has_waited_for_pages && vocoder.stage == PrimingStage::Priming
                });
        let takeover = self.prime_takeover(path, index + self.fill_frames);
        self.active_vocoder().origin = path.origin;
        self.voicing = Voicing::Filling(UnitRateFill {
            origin: path.origin,
            from_index: index,
            from_frame: (position >> 32) as i64,
            composed_end: (index, position),
            takeover,
            is_path_moved: false,
            previous_place: None,
            fade_out_from: None,
            is_placement_changed: false,
            late_pages_from: is_fill_for_late_pages.then_some(i64::MIN),
        });
        self.unprepared_starts.add(Losses::lost(1));
    }

    /// Primes the active vocoder for a takeover at `index`, where the path leaves time for one.
    fn prime_takeover<A>(&mut self, path: ClipPath<'_, F, A>, index: i64) -> Takeover {
        // A vocoder that took over shortly before a jump would be left there unprimed for it:
        // the unit-step fill goes on instead.
        if self.jumps_soon_after(path, index) {
            self.no_takeover_before_jump(path.transport)
        } else if self.active_vocoder().start_fill_priming(path, index, true) {
            Takeover::At(index)
        } else {
            Takeover::Later
        }
    }

    /// What becomes of a takeover where the path jumps too soon. A song that goes round a loop
    /// shorter than a priming looks ahead, after every change queued, wraps within every priming
    /// there could be.
    fn no_takeover_before_jump(&self, transport: &Transport) -> Takeover {
        let last = transport.at(Frame::new(u64::MAX));
        let (Some(region), Playback::Playing { from, .. }) = (last.loop_region(), last.playback())
        else {
            return Takeover::Later;
        };
        // Past the loop's end the song does not go round it.
        if from >= region.end() {
            return Takeover::Later;
        }
        let mut view = last.tempo_map().view(last.sample_rate());
        let seconds = view.seconds_at(region.end()).get() - view.seconds_at(region.start()).get();
        if seconds * last.sample_rate().get() <= self.search_ahead_frames as f64 {
            Takeover::NeverInShortLoop
        } else {
            Takeover::Later
        }
    }

    /// Whether a clip that sounds is ready: whether waiting longer changes nothing of it.
    fn is_ready_while_sounding(&mut self) -> bool {
        match self.voicing.fill().map(|fill| fill.takeover) {
            Some(Takeover::NeverInShortLoop) => true,
            Some(Takeover::Later) => false,
            Some(Takeover::At(_)) | None => self.active_vocoder().stage == PrimingStage::Primed,
        }
    }

    /// Whether the path jumps after `index` sooner than a priming takes: playback wraps, or a
    /// queued change moves it. It asks of the path: a loop that is set and that playback is past,
    /// or far from, answers no.
    fn jumps_soon_after<A>(&mut self, path: ClipPath<'_, F, A>, index: i64) -> bool {
        let (from, to) = (index + 1, index + 1 + self.search_ahead_frames as i64);
        let mut spans = path
            .transport
            .spans(path.output_frame_of(from)..path.output_frame_of(to));
        let grid = (self.length, self.hop);
        spans.any(|(span, now)| now.jumps_between(span.start, span.end).total() > 0)
            || path
                .queued_jumps(from..to, grid, &mut self.hint)
                .next()
                .is_some()
    }

    /// Writes to `out` the source read at unit step from `from`, an index and the source frame
    /// there, over the indices of `side`.
    fn read_fill<M: FrameSource<F>>(
        &mut self,
        source: &mut PathReader<'_, '_, F, M>,
        side: &SpliceSide<'_, F, M::Audio>,
        index: i64,
        from: (i64, i64),
        out: &mut [F],
        missing: &mut [bool],
    ) {
        let len = out.len() / self.channels.count();
        // A frame read where its page is not in is silent and marked in `missing`. A unit-step
        // fill is no further from the path than the windows of a vocoder reach, so its pages are
        // mostly those the path's own frames ask for.
        for (i, position) in self.fill_positions[..=len].iter_mut().enumerate() {
            let frame = from.1 + (index - from.0) + i as i64;
            *position = PlaybackPosition::new(i128::from(frame) << 32);
        }
        let clip = source.path.clip;
        let reader = if side.is_old_side {
            &clip.reader_to_file_end
        } else {
            &clip.reader
        };
        let read = PlanesMut::new(out, self.channels).is_ok_and(|mut planes| {
            source.frame_source.read_along(
                &clip.audio,
                reader,
                Interpolation::CubicHermite,
                &self.fill_positions[..=len],
                &mut planes,
                &mut missing[..len],
            )
        });
        if !read {
            out.fill(F::ZERO);
        }
    }

    /// Primes the spare for the next jump of the position that is known ahead: a queued seek,
    /// or a jump found along the path, a loop's wrap or a jump of the time map. Whether it is
    /// priming still.
    fn prime_for_next_jump<M: FrameSource<F>>(
        &mut self,
        frame_source: &mut M,
        block: &ComposedBlock<'_, F, M::Audio>,
        clip: &PreparedConfig<F, M::Audio>,
    ) -> bool {
        let next = block.from + block.frames;
        let now = block.transport.at(next);
        let Some(roll) = TransportRoll::of(now) else {
            return false;
        };
        let origin = IndexOrigin::RollStart(roll);
        // The first index not composed for good: those from it on are composed ahead.
        let emitted = next.get() as i64 - roll.since.get() as i64;
        let composed = emitted + COMPOSE_AHEAD_FRAMES as i64;
        let horizon = composed + self.search_ahead_frames as i64;
        // The spare has the frames before a switch until they are out.
        if self.switched_at.is_some_and(|at| next < at) {
            return false;
        }
        self.switched_at = None;
        if self.primed_jump_index.is_some_and(|at| at < emitted) {
            self.primed_jump_index = None;
        }
        // Past the horizon nothing is prepared.
        let end = Frame::new(roll.since.get().saturating_add_signed(horizon + 1));
        let queued = self.queued_jump(block, clip, roll, next..end);
        let path = ClipPath {
            transport: block.transport,
            clip,
            origin,
        };
        // A clip that is silent is primed for what comes by where it next sounds.
        // Between the queued changes a path jumps at a loop's wrap or at a jump of the time map,
        // and nowhere else.
        let may_jump = now.loop_region().is_some() || has_several_segments(clip);
        let looks = may_jump && !block.is_silent_ahead;
        let found = match looks {
            true => self.search_for_jump(path, composed, horizon, block.frames),
            false => {
                self.jump_search = None;
                None
            }
        };
        let target = match (queued, found) {
            (Some((after, seek)), found) if found.is_none_or(|at| seek <= at) => {
                Some((after, seek))
            }
            (_, found) => found.map(|at| (origin, at)),
        };
        let looked = !looks
            || self
                .jump_search
                .is_none_or(|search| search.looked_to >= horizon);
        let Some((origin, index)) = target else {
            if looked {
                self.primed_jump_index = None;
            }
            return false;
        };
        let path = ClipPath { origin, ..path };
        let steps = self.hop_edges_crossed(block.from, block.frames);
        let (before, detects) = (self.primed_jump_index, has_transient_detector(clip));
        let spare = self.spare_vocoder();
        let kept = before == Some(index)
            && spare.stage != PrimingStage::Idle
            && spare.keeps_transients == detects
            && (spare.origin == origin || block.has_new_publication)
            && (!block.has_new_publication || {
                let (position, _) = spare.position_and_step_at(path, index);
                (position - spare.first_position as f64 / COUNTS_PER_FRAME).abs() < 1.0
            });
        if kept {
            spare.origin = origin;
        } else if !spare.start_priming(path, index, true) {
            self.primed_jump_index = None;
            return false;
        }
        spare.prime_steps(frame_source, path, steps);
        let priming = spare.stage == PrimingStage::Priming;
        self.primed_jump_index = Some(index);
        priming && block.is_silent_ahead
    }

    /// The first change queued in `frames`, from where `roll` is in force, that the path jumps at:
    /// its index and what it counts from. None where a stop comes first: what a start after it
    /// brings is primed for once the transport stands.
    fn queued_jump<A>(
        &mut self,
        block: &ComposedBlock<'_, F, A>,
        clip: &PreparedConfig<F, A>,
        roll: TransportRoll,
        frames: Range<Frame>,
    ) -> Option<(IndexOrigin, i64)> {
        let from = frames.start;
        let path = ClipPath {
            transport: block.transport,
            clip,
            origin: IndexOrigin::RollStart(roll),
        };
        for (span, then) in block.transport.spans(frames).skip(1) {
            let at = span.start;
            let index = at.get() as i64 - roll.since.get() as i64;
            let then = TransportRoll::of(then)?;
            if then == roll {
                let grid = (self.length, self.hop);
                let mut here = path.queued_jumps(index..index + 1, grid, &mut self.hint);
                if here.next().is_some() {
                    return Some((path.origin, index));
                }
                continue;
            }
            // The other vocoder of a silent clip is primed for its next sound, whichever roll that
            // is of.
            let sounds_before = || {
                next_sounding_frame(block.transport, clip, from)
                    .is_some_and(|(sounds, _)| sounds < at)
            };
            let seeks = then.since == roll.since && (!block.is_silent_ahead || sounds_before());
            return seeks.then_some((IndexOrigin::RollStart(then), index));
        }
        None
    }

    /// The index of the first jump of the path after `composed`, as far as `horizon`, looked for
    /// after a block of `frames` frames.
    fn search_for_jump<A>(
        &mut self,
        path: ClipPath<'_, F, A>,
        composed: i64,
        horizon: i64,
        frames: Samples,
    ) -> Option<i64> {
        let mut search = match self
            .jump_search
            .filter(|search| search.origin == path.origin)
        {
            Some(mut search) => {
                // Past the jump found, it looks on from there.
                if search.jump_index.is_some_and(|at| at < composed) {
                    search.jump_index = None;
                }
                search
            }
            None => {
                // From the last frame emitted, so that a jump among the frames composed ahead is
                // one found.
                let index = composed - COMPOSE_AHEAD_FRAMES as i64 - 1;
                let mut state = [FrameState::default()];
                path.states_from(index, &mut state, &mut self.hint);
                let [state] = state;
                JumpSearch {
                    origin: path.origin,
                    looked_to: index,
                    last_state: state,
                    last_path: LinearPath::through(index, &state),
                    has_sounded: state.sounds,
                    jump_index: None,
                }
            }
        };
        let map = path.clip.map.as_ref();
        let mut states = [FrameState::default(); PLACE_CHUNK_FRAMES];
        for _ in 0..frames.get() / PLACE_CHUNK_FRAMES + SEARCH_CHUNKS_PER_BLOCK {
            if search.jump_index.is_some() || search.looked_to >= horizon {
                break;
            }
            let len = ((horizon - search.looked_to) as usize).min(PLACE_CHUNK_FRAMES);
            path.states_from(search.looked_to + 1, &mut states[..len], &mut self.hint);
            for state in &states[..len] {
                let index = search.looked_to + 1;
                search.looked_to = index;
                let grid = (self.length, self.hop);
                let jumps = search.has_sounded
                    && jumps_off_line(
                        &search.last_state,
                        &search.last_path,
                        state,
                        index,
                        map,
                        grid,
                    );
                if state.sounds {
                    search.last_path = LinearPath::through(index, state);
                    search.has_sounded = true;
                }
                search.last_state = *state;
                if jumps {
                    search.jump_index = Some(index);
                    break;
                }
            }
        }
        self.jump_search = Some(search);
        search.jump_index
    }

    /// The next index the clip sounds at from `after` on, by the transport and its queued changes.
    /// Where it sounds nowhere and the transport comes to stand, the one it sounds at if it plays
    /// from there.
    fn next_sounding_index<A>(
        transport: &Transport,
        clip: &PreparedConfig<F, A>,
        after: Frame,
    ) -> Option<(IndexOrigin, i64)> {
        if let Some((sounds, now)) = next_sounding_frame(transport, clip, after) {
            let roll = TransportRoll::of(now)?;
            let index = sounds.get().saturating_sub(roll.since.get());
            return (index <= FARTHEST_READIED_INDEX)
                .then_some((IndexOrigin::RollStart(roll), index as i64));
        }
        let last = transport.at(Frame::new(u64::MAX));
        let Playback::Stopped { beat } = last.playback() else {
            return None;
        };
        let mut view = last.tempo_map().view(last.sample_rate());
        let now = view.seconds_at(beat).get();
        let start = view.seconds_at(clip.start).get();
        let frames = ((start - now) * last.sample_rate().get() - 1e-6).ceil();
        (frames <= FARTHEST_READIED_INDEX as f64)
            .then_some((IndexOrigin::StoppedAt(beat), frames.max(0.0) as i64))
    }

    /// Takes the steps of a fill's priming that the hops of the output indices `indices` of
    /// `side`, whose first is `index`, bring, once its pages are in.
    fn prime_fill<M: FrameSource<F>>(
        &mut self,
        source: &mut PathReader<'_, '_, F, M>,
        vocoder: usize,
        side: &SpliceSide<'_, F, M::Audio>,
        index: i64,
        indices: Range<i64>,
    ) {
        let from = side.first_frame + Samples::new((indices.start - index) as usize);
        let frames = Samples::new((indices.end - indices.start).max(0) as usize);
        let edges = self.hop_edges_crossed(from, frames);
        // A priming this fill started to look for transients has the detector's steps on top of
        // the frames'. They are spread evenly over the fill, on quarters of the node's hops, so that none of
        // them are in one call.
        let quarter = (self.hop as u64 / 4).max(1);
        let edge = |frame: u64| frame.saturating_add(self.hop_offset_frames) / quarter;
        let per = self.fill_frames as u64 / quarter;
        let first = edge(from.get());
        let base = first - first % per;
        let primable = &mut self.vocoders[vocoder];
        let steps = if primable.priming_scan_steps > 0 {
            let total = (FILL_PRIMING_STEPS_PER_HOP * self.fill_frames as usize / self.hop
                + primable.priming_scan_steps) as u64;
            let taken = |edge: u64| (edge - base) * total / per;
            taken(edge(from.get() + frames.get() as u64)) - taken(first)
        } else {
            FILL_PRIMING_STEPS_PER_HOP as u64 * edges
        };
        if primable.stage == PrimingStage::Priming
            && primable.has_loaded_priming_pages(source.frame_source, source.path.clip)
        {
            for _ in 0..steps {
                primable.priming_step(source);
            }
        }
    }

    /// The hop edges of the node's own grid that a block crosses.
    fn hop_edges_crossed(&self, from: Frame, frames: Samples) -> u64 {
        let edge = |frame: u64| frame.saturating_add(self.hop_offset_frames) / self.hop as u64;
        edge(from.get().saturating_add(frames.get() as u64)) - edge(from.get())
    }

    /// Gets ready for what is to sound after `block`, a cell of the grid.
    fn prepare_at_edge<M: FrameSource<F>>(
        &mut self,
        frame_source: &mut M,
        block: ComposedBlock<'_, F, M::Audio>,
        clip: &PreparedConfig<F, M::Audio>,
    ) -> bool {
        if block.has_new_publication {
            self.jump_search = None;
            self.active_vocoder()
                .recheck_transients(block.transport, clip);
        }
        let spared = self.prime_for_next_jump(frame_source, &block, clip);
        if !block.is_silent_ahead {
            self.seen_ahead = SeenAhead::NotSilent;
            return self.is_ready_while_sounding();
        }
        self.voicing = self.voicing.without_fill();
        // Decided anew each time: a place that was to sound may sound no more, as once the song
        // has passed it, and a priming for it would wait for pages that nothing reads.
        let composed = block.from + block.frames + Samples::new(COMPOSE_AHEAD_FRAMES);
        let target = Self::next_sounding_index(block.transport, clip, composed);
        self.seen_ahead = SeenAhead::Silent {
            sounds_next: target,
        };
        let primable = self.active_vocoder();
        let kept = target.is_some_and(|(origin, index)| {
            // A priming made standing is that of the roll that comes: nothing of it was heard.
            let same_count = origin == primable.origin
                || matches!(
                    (primable.origin, origin),
                    (IndexOrigin::StoppedAt(_), IndexOrigin::RollStart(_))
                );
            primable.stage != PrimingStage::Idle
                && same_count
                && index == primable.first_index
                && has_transient_detector(clip) == primable.keeps_transients
                // A priming for a place where the clip no longer sounds, as after a slower
                // tempo has run its audio out, would wait for pages that nothing reads.
                && primable.sounds_at(
                    ClipPath {
                        transport: block.transport,
                        clip,
                        origin,
                    },
                    index,
                )
                && {
                    let path = ClipPath {
                        transport: block.transport,
                        clip,
                        origin,
                    };
                    let (position, _) = primable.position_and_step_at(path, index);
                    (position - primable.first_position as f64 / COUNTS_PER_FRAME).abs() < 1.0
                }
        });
        if let Some((origin, _)) = target.filter(|_| kept) {
            primable.origin = origin;
        }
        if !kept {
            primable.stage = PrimingStage::Idle;
            if let Some((origin, index)) = target {
                let path = ClipPath {
                    transport: block.transport,
                    clip,
                    origin,
                };
                primable.start_priming(path, index, true);
            }
        }
        let origin = self.active_vocoder().origin;
        let steps = self.hop_edges_crossed(block.from, block.frames);
        let path = ClipPath {
            transport: block.transport,
            clip,
            origin,
        };
        let primable = self.active_vocoder();
        primable.prime_steps(frame_source, path, steps);
        // A clip that is silent, and priming for what a queued seek brings, is not ready to sleep.
        primable.stage != PrimingStage::Priming && !spared
    }
}

impl<F, M> ClipRenderer<F, M> for VocoderRenderer<F>
where
    F: Float + FftFloat,
    M: FrameSource<F>,
{
    const TIED_TO_TRANSPORT_ROLL: bool = true;

    fn is_new_side(
        &self,
        prior: &FrameState,
        next: &FrameState,
        map: Option<&ClipMap>,
        at: Frame,
    ) -> bool {
        // A vocoder's side ends at every jump: the frames after it are another vocoder's, or
        // the source's under a unit-step fill. So it does where small moves add up to one.
        let primable = &self.vocoders[self.active_vocoder_index];
        let added_up = || match (primable.origin, primable.next_jump) {
            (IndexOrigin::RollStart(roll), Some(jump)) => {
                at.get() as i64 - roll.since.get() as i64 == jump.first_index
            }
            _ => false,
        };
        is_other_side(prior, next, map, self.length, self.hop)
            || prior.sounds && next.sounds && added_up()
    }

    fn next_state_changed(
        &mut self,
        transport: &Transport,
        clip: Option<&PreparedConfig<F, M::Audio>>,
        from: Frame,
        then: &FrameState,
        now: &FrameState,
    ) {
        for primable in &mut self.vocoders {
            let origin = primable.origin;
            match (clip, origin) {
                (Some(clip), IndexOrigin::RollStart(roll)) => {
                    let path = ClipPath {
                        transport,
                        clip,
                        origin,
                    };
                    primable.refresh_next_jump(path, from.get() as i64 - roll.since.get() as i64);
                }
                _ => primable.next_jump = None,
            }
        }
        // One that is where it was has moved nothing.
        if then.sounds && now.sounds && !then.reads_same_position(now) {
            let moved = (now.position - then.position) as f64 / COUNTS_PER_FRAME;
            // The frame is of the vocoder from before a jump that has not come out.
            let before = self.switched_at.is_some_and(|at| from < at);
            let primable = &mut self.vocoders[self.active_vocoder_index ^ usize::from(before)];
            if !primable.try_follow_move(moved, now.step / COUNTS_PER_FRAME) {
                self.voicing.move_path();
            }
        }
    }

    fn discard_composed_from(&mut self, from: Frame) {
        // What was taken over for a jump that has not come out is looked at anew: the frames
        // before it are the other vocoder's again.
        if self.switched_at.is_some_and(|at| from < at) {
            self.primed_jump_index = Some(self.active_vocoder().first_index);
            self.active_vocoder_index ^= 1;
            self.switched_at = None;
        }
    }

    fn on_placement_changed(&mut self) {
        if let Some(fill) = self.voicing.fill_mut() {
            fill.is_placement_changed = true;
        }
    }

    fn on_discontinuity(&mut self) {
        self.active_vocoder().stage = PrimingStage::Idle;
        (self.switched_at, self.voicing) = (None, self.voicing.without_fill());
    }

    fn on_audio_replaced(&mut self) {
        self.reset();
    }

    fn render(
        &mut self,
        frame_source: &mut M,
        side: SpliceSide<'_, F, M::Audio>,
        out: &mut [F],
        missing: &mut [bool],
    ) {
        let width = self.channels.count();
        let len = side.positions.len() - 1;
        missing[..len].fill(false);
        let silence = |out: &mut [F]| out[..width * len].fill(F::ZERO);
        let Some(roll) = side.roll else {
            return silence(out);
        };
        let origin = IndexOrigin::RollStart(roll);
        let index = side.first_frame.get() as i64 - roll.since.get() as i64;
        let mut source = PathReader {
            frame_source,
            path: ClipPath {
                transport: side.transport,
                clip: side.clip,
                origin,
            },
        };
        let position = side.positions[0].get();
        if !side.is_old_side {
            self.switch_to_primed(origin, index, side.first_frame, position);
        }
        // The frames before a switch are the other vocoder's, and so is what is run on from it.
        let now = match self.switched_at {
            Some(at) if side.first_frame < at || side.is_old_side && side.first_frame == at => {
                self.active_vocoder_index ^ 1
            }
            _ => self.active_vocoder_index,
        };
        let current = now == self.active_vocoder_index;
        // A unit-step fill in hand goes on for its roll. Past where the vocoder took over, and past
        // what may be composed again, it is done; so it is once the vocoder has taken over where
        // the path moves, which is then a move of the vocoder's and starts a unit-step fill of its
        // own. One the splice crossfades away from is done with the vocoder still fading in.
        let moved = self.voicing.is_path_moved() || self.vocoders[now].is_past_jump(index);
        let over = COMPOSE_AHEAD_FRAMES as i64
            * match (current && !side.is_old_side, side.is_crossfaded, moved) {
                (true, true, _) => 0,
                (true, false, true) => 1,
                _ => 3,
            };
        let done = |takeover: i64| index >= takeover + over;
        let is_over =
            |fill: UnitRateFill| fill.origin != origin || fill.takeover.index().is_some_and(done);
        if self.voicing.fill().is_some_and(is_over) {
            self.voicing = self.voicing.without_fill();
        }
        // The index from which the priming of a fill counts its hops.
        let mut primes_from = index;
        if let Some(mut fill) = self.voicing.fill().filter(|_| !side.is_old_side && current) {
            // A move while the vocoder fades in is its own, once it has.
            let taken_over = fill
                .takeover
                .index()
                .is_some_and(|takeover| index >= takeover);
            fill.is_path_moved &= taken_over;
            if side.is_crossfaded {
                (fill.previous_place, fill.fade_out_from) = (None, None);
            }
            let (next, expected) = fill.composed_end;
            // Frames composed again are a change's. The source is not placed anew for each, as
            // changes closer than a splice is long would leave nothing but splices, at neither
            // the source's pitch nor its level. It reads on from its place until it has for a
            // fill's length, or the path is further from it than it covers in one, and in one
            // at unit step where it is slower.
            let lag = (position >> 32) as i64 - (fill.from_frame + index - fill.from_index);
            let speed = (side.positions[len].get() - position).unsigned_abs() as f64
                / COUNTS_PER_FRAME
                / len as f64;
            let spent = index >= fill.from_index + self.fill_frames
                || lag.unsigned_abs() > (self.fill_frames as f64 * speed.max(1.0)) as u64;
            // Composed past where it left off, or with the path jumped there: a wrap, a jump of
            // the map.
            let jumped =
                index > next || index == next && (position - expected).unsigned_abs() > 1u128 << 32;
            // Nor has a place frames from before it was placed: after a wrap, say.
            let before = index < fill.from_index;
            let again = index != next || jumped || fill.is_placement_changed;
            if jumped || before || fill.is_placement_changed || index < next && spent {
                fill.is_placement_changed = false;
                fill.move_to_path(index, position, side.is_crossfaded);
            }
            self.voicing = Voicing::Filling(fill);
            // Where the path moved what it primes for, it primes anew.
            let moved = again
                && !taken_over
                && fill.takeover.index().is_some_and(|takeover| {
                    let primable = self.active_vocoder();
                    if primable.is_past_jump(index) {
                        return true;
                    }
                    let (there, _) = primable.position_and_step_at(source.path, takeover);
                    (there - primable.first_position as f64 / COUNTS_PER_FRAME).abs() > 1.0
                });
            if moved {
                fill.takeover = self.prime_takeover(source.path, index + self.fill_frames);
                self.vocoders[now].origin = origin;
                self.voicing = Voicing::Filling(fill);
            }
        }
        let primable = &mut self.vocoders[now];
        let follows = primable.stage == PrimingStage::Primed
            && primable.can_continue_at(origin, index, position)
            && !(current && !side.is_old_side && self.voicing.is_path_moved())
            && (side.is_old_side || !primable.is_past_jump(index));
        if self.voicing.fill().is_none() || !current {
            if follows {
                primable.origin = origin;
            } else if side.is_old_side {
                // A run on is of frames the vocoder has made: without them it is silent.
                return silence(out);
            } else {
                let after = !side.is_crossfaded
                    && primable.continue_old_output(&mut source, index, &mut self.fade_out_buffer);
                self.start_fill(source.path, index, position);
                if let Some(fill) = self.voicing.fill_mut().filter(|_| after) {
                    fill.fade_out_from = Some(index);
                }
            }
        }
        let end = index + len as i64;
        // No jump comes soon any more: the loop is off, or longer, or past, or a change is.
        // Asked of every 64th index of the roll after the fill's first, whichever piece that is
        // in, so that the takeover is the same frame however the frames are asked for.
        if let Some(mut fill) = self.voicing.fill().filter(|_| !side.is_old_side && current) {
            let first = index.max(fill.from_index + 1);
            let asked = first + (-first).rem_euclid(COMPOSE_AHEAD_FRAMES as i64);
            if fill.takeover.index().is_none() && asked < index + len as i64 {
                let takeover = asked + self.fill_frames;
                if self.jumps_soon_after(source.path, takeover) {
                    fill.takeover = self.no_takeover_before_jump(source.path.transport);
                } else if self.vocoders[now].sounds_at(source.path, takeover) {
                    let there = side.positions[(asked - index) as usize].get();
                    fill.move_to_path(asked, there, false);
                    primes_from = asked;
                    fill.takeover =
                        if self.vocoders[now].start_fill_priming(source.path, takeover, true) {
                            Takeover::At(takeover)
                        } else {
                            Takeover::Later
                        };
                } else {
                    fill.takeover = Takeover::Later;
                }
                self.voicing = Voicing::Filling(fill);
            }
        }
        if let Some(mut fill) = self.voicing.fill().filter(|_| current) {
            // The priming goes on by the hops of what is composed: to where it is to take over, and
            // then from there.
            let due = fill
                .takeover
                .index()
                .map_or(end, |takeover| takeover.clamp(primes_from, end));
            self.prime_fill(&mut source, now, &side, index, primes_from..due);
            let mut primed_to = due;
            // Not ready where it was to take over, as with pages late: it is primed for a frame
            // further on, so that no block makes up what is left. The source read meanwhile is
            // moved to the path's place, which the pages of a source follow.
            if let Some(takeover) = fill.takeover.index()
                && self.vocoders[now].stage != PrimingStage::Primed
                && end > takeover
            {
                let late = takeover.max(index);
                if self.vocoders[now].has_waited_for_pages {
                    fill.late_pages_from.get_or_insert(late);
                }
                let further = late + self.fill_frames;
                // One that had its pages and is not ready had too little time to look for
                // transients as well: it goes without, and takes them up where it takes over.
                let may_look = self.vocoders[now].has_waited_for_pages;
                let primed = &mut self.vocoders[now];
                fill.takeover = if primed.start_fill_priming(source.path, further, may_look) {
                    Takeover::At(further)
                } else {
                    Takeover::Later
                };
                let there = side.positions[(late - index) as usize].get();
                fill.move_to_path(late, there, false);
                self.vocoders[now].origin = origin;
                self.voicing = Voicing::Filling(fill);
                primed_to = late;
            }
            self.prime_fill(&mut source, now, &side, index, primed_to..end);
            let primable = &mut self.vocoders[now];
            let takes_over = fill
                .takeover
                .index()
                .filter(|&takeover| primable.stage == PrimingStage::Primed && end > takeover);
            if let Some(takeover) = takes_over {
                // One primed without looking for transients, or for a clip that has since stopped
                // or started asking for them, does as the clip asks from here.
                let looks = has_transient_detector(source.path.clip);
                if primable.keeps_transients != looks {
                    primable.set_transients(looks);
                    let at = primable
                        .last_stated_position
                        .unwrap_or(fill.from_frame + takeover - fill.from_index);
                    primable.restart_detector(at - (primable.length + primable.hop) as i64);
                }
                primable.synthesize_until(&mut source, end);
            }
            if !side.is_old_side {
                fill.composed_end = (end, side.positions[len].get());
                self.voicing = Voicing::Filling(fill);
            }
            let out = &mut out[..width * len];
            let from = (fill.from_index, fill.from_frame);
            self.read_fill(&mut source, &side, index, from, out, missing);
            if let Some((from, position, moved)) = fill.previous_place
                && index < moved + COMPOSE_AHEAD_FRAMES as i64
            {
                let mut left = core::mem::take(&mut self.previous_place_buffer);
                let old = &mut left[..width * len];
                self.read_fill(&mut source, &side, index, (from, position), old, missing);
                for (old, new) in old.chunks_exact(len).zip(out.chunks_exact_mut(len)) {
                    for (k, (old, new)) in old.iter().zip(new).enumerate() {
                        let gain = crossfade_gain(index + k as i64, moved);
                        *new = crossfade(*old, *new, gain);
                    }
                }
                self.previous_place_buffer = left;
            }
            if let Some(takeover) = takes_over {
                let primable = &self.vocoders[now];
                let stride = primable.capacity;
                for c in 0..width {
                    let ring = &primable.output_ring[c * stride..(c + 1) * stride];
                    for (k, sample) in out[c * len..(c + 1) * len].iter_mut().enumerate() {
                        let at = index + k as i64;
                        if at >= takeover && (primable.ring_start..primable.ring_end).contains(&at)
                        {
                            let gain = crossfade_gain(at, takeover);
                            let new = ring[at.rem_euclid(stride as i64) as usize];
                            *sample = crossfade(*sample, new, gain);
                        }
                    }
                }
            }
            if let Some(late) = fill.late_pages_from {
                let to = takes_over.map_or(i64::MAX, |at| at + COMPOSE_AHEAD_FRAMES as i64);
                for (at, missing) in (index..).zip(missing[..len].iter_mut()) {
                    *missing |= (late..to).contains(&at);
                }
            }
            if let Some(from) = fill.fade_out_from {
                let begun = usize::try_from(index - from)
                    .unwrap_or(COMPOSE_AHEAD_FRAMES)
                    .min(COMPOSE_AHEAD_FRAMES);
                let old = self
                    .fade_out_buffer
                    .as_chunks::<COMPOSE_AHEAD_FRAMES>()
                    .0
                    .iter();
                for (old, new) in old.zip(out.chunks_exact_mut(len)) {
                    for (k, (old, new)) in old[begun..].iter().zip(new).enumerate() {
                        let gain = crossfade_gain(index + k as i64, from);
                        *new = crossfade(*old, *new, gain);
                    }
                }
            }
            return;
        }
        let primable = &mut self.vocoders[now];
        primable.synthesize_until(&mut source, end);
        let stride = primable.capacity;
        for c in 0..width {
            let ring = &primable.output_ring[c * stride..(c + 1) * stride];
            for (k, sample) in out[c * len..(c + 1) * len].iter_mut().enumerate() {
                let at = index + k as i64;
                *sample = if (primable.ring_start..primable.ring_end).contains(&at) {
                    ring[at.rem_euclid(stride as i64) as usize]
                } else {
                    F::ZERO
                };
            }
        }
    }

    fn frames_to_grid_edge(&self, from: Frame) -> usize {
        // The grid has the node's hop edges among its own.
        let into = from.get().saturating_add(self.hop_offset_frames) % COMPOSE_AHEAD_FRAMES as u64;
        COMPOSE_AHEAD_FRAMES - into as usize
    }

    /// Decides at the edges of the grid only, of the cell that ends there, so that no decision
    /// sees where a call starts.
    fn prepare_ahead(
        &mut self,
        frame_source: &mut M,
        block: ComposedBlock<'_, F, M::Audio>,
    ) -> bool {
        let Some(clip) = block.clip else {
            self.reset();
            return true;
        };
        if block.has_new_publication {
            self.has_unseen_publication = true;
            self.is_ready_at_edge = false;
        }
        let end = block.from + block.frames;
        let to_edge = <Self as ClipRenderer<F, M>>::frames_to_grid_edge(self, end);
        if to_edge < COMPOSE_AHEAD_FRAMES {
            // A silent clip may sleep on this, and is not woken to prime: the edge has to have
            // seen it silent, and what it primes for has to be what sounds next still.
            let composed = end + Samples::new(COMPOSE_AHEAD_FRAMES);
            let is_seen = !block.is_silent_ahead
                || self.seen_ahead
                    == SeenAhead::Silent {
                        sounds_next: Self::next_sounding_index(block.transport, clip, composed),
                    };
            return self.is_ready_at_edge && is_seen;
        }
        let cell = Samples::new(COMPOSE_AHEAD_FRAMES);
        let block = ComposedBlock {
            from: Frame::new(end.get().saturating_sub(cell.get() as u64)),
            frames: cell,
            has_new_publication: core::mem::take(&mut self.has_unseen_publication),
            ..block
        };
        self.is_ready_at_edge = self.prepare_at_edge(frame_source, block, clip);
        self.is_ready_at_edge
    }

    fn clear(&mut self) {
        self.reset();
    }
}
