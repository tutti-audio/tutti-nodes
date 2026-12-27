//! The engine of a stretched clip: a phase vocoder over the clip's path.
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
//! There are two vocoders, or heads. A jump of the path that is known far enough ahead, a queued
//! seek, a loop's wrap or a jump of the time map, is primed for by the spare one while the other
//! sounds, and on the frame of the jump they change places. A head reads only its own side of a
//! jump: it goes on along its line past one, which is the side that fades.

use crate::check::PreparedConfig;
use crate::material::Material;
use crate::place::{State, next_sound, place, place_from};
use crate::processor::{AHEAD, Block, Engine, Roll, Side};
use crate::settings::{FASTEST, VocoderSettings, detector_span};
use crate::value::ClipMap;
use core::ops::Range;
use tutti_buffers::{ChannelCount, Float, Planes, PlanesMut};
use tutti_dsp_sample::{Interpolation, PlaybackPosition};
use tutti_dsp_stft::{FftFloat, HopOffset, PlacedVocoder, TransientDetector, Transients};
use tutti_rt_metrics::CounterWriter;
use tutti_timeline::{Playback, Transport};
use tutti_units::{Beat, Frame, Losses, SampleRate, Samples};

const COUNTS: f64 = (1u64 << 32) as f64;

/// The frames placed at once on the way to a synthesis frame's centre.
const CHUNK: usize = 65;

/// The line the clip's path was last on where it sounded: what a frame it does not sound at
/// reads by.
#[derive(Clone, Copy, Default)]
struct Line {
    index: i64,
    /// Source frames.
    position: f64,
    /// Source frames a frame.
    step: f64,
}

impl Line {
    fn of(index: i64, state: &State) -> Self {
        Self {
            index,
            position: state.position as f64 / COUNTS,
            step: state.step / COUNTS,
        }
    }

    fn at(&self, index: i64) -> f64 {
        self.position + self.step * (index - self.index) as f64
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Idle,
    Priming,
    Primed,
}

/// What the vocoder's indices count from.
#[derive(Clone, Copy, PartialEq)]
enum Anchor {
    /// The roll of a transport that stands on this beat, whenever it comes.
    Standing(Beat),
    /// The frame a transport rolls from, now or by a queued change.
    Rolled(Roll),
}

/// The frames a priming under a bridge takes each hop: more than the one of a priming ahead,
/// since what is skipped or heard twice grows with the bridge.
const BRIDGE_STEPS: usize = 2;

/// The source played at unit step while the vocoder primes. A source is at the session's rate, so
/// a unit step is a source frame a frame, at the source's own pitch.
#[derive(Clone, Copy)]
struct Bridge {
    anchor: Anchor,
    /// An index of it and the source frame there, from which it goes on a frame a frame.
    from: i64,
    position: i64,
    /// The index after the last it was composed for, and the path's position there.
    next: (i64, i128),
    /// The index the vocoder is primed for, where it takes over: none where the clip does not
    /// sound there.
    join: Option<i64>,
    /// The place the source was read from before it was moved to the path's, and the index of the
    /// move: the two are crossfaded over [`AHEAD`] frames from there.
    left: Option<(i64, i64, i64)>,
    /// The index it started on, where nothing else crossfades onto it: what the vocoder went on to
    /// is faded out over [`AHEAD`] frames from there.
    after: Option<i64>,
    /// The clip was laid elsewhere on the timeline: the source read is placed on the path at once.
    relaid: bool,
}

impl Bridge {
    /// Reads the source from the path's place on, `position` at `index`. It is crossfaded there,
    /// unless the voice does so, as `spliced` says. One in the middle of a crossfade stays where it
    /// is: it is near the path.
    fn place(&mut self, index: i64, position: i128, spliced: bool) {
        if !spliced {
            let fades = |from: Option<i64>| from.is_some_and(|from| index < from + AHEAD as i64);
            if fades(self.left.map(|left| left.2)) {
                return;
            }
            self.left = Some((self.from, self.position, index));
        }
        (self.from, self.position) = (index, (position >> 32) as i64);
    }
}

/// The gain of the side a crossfade goes to, at `at` of one that starts at `from`: linear, the
/// two gains summing to 1, as the splices of the clip are.
fn faded(at: i64, from: i64) -> f64 {
    ((at - from) as f64 / AHEAD as f64).clamp(0.0, 1.0)
}

/// The place of one frame of the path, as the clip and the transport give it.
struct Path<'a, F: Float, A> {
    transport: &'a Transport,
    clip: &'a PreparedConfig<F, A>,
    anchor: Anchor,
}

// Not derived: a derive would ask `A` to be copied, which the references do not need.
impl<F: Float, A> Clone for Path<'_, F, A> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<F: Float, A> Copy for Path<'_, F, A> {}

impl<F: Float, A> Path<'_, F, A> {
    /// The output frame of `index`, where the anchor is of a roll.
    fn frame(&self, index: i64) -> Frame {
        let since = match self.anchor {
            Anchor::Standing(_) => Frame::ZERO,
            Anchor::Rolled(roll) => roll.since,
        };
        Frame::new(since.get().saturating_add_signed(index))
    }

    /// Writes to `states` the path from `index` on. The path of a roll is nowhere before the roll
    /// and after it.
    fn place(&self, index: i64, states: &mut [State], hint: &mut usize) {
        let index = index.max(0) as u64;
        match self.anchor {
            Anchor::Standing(beat) => {
                let last = self.transport.at(Frame::new(u64::MAX));
                place_from(last, self.clip, beat, index, states, hint);
            }
            Anchor::Rolled(roll) => {
                let from = Frame::new(roll.since.get().saturating_add(index));
                place(self.transport, Some(self.clip), from, states, hint);
                let to = from + Samples::new(states.len());
                for (span, now) in self.transport.spans(from..to) {
                    if Roll::of(now) != Some(roll) {
                        let at = |frame: Frame| (frame.get() - from.get()) as usize;
                        states[at(span.start)..at(span.end)].fill(State::default());
                    }
                }
            }
        }
    }
}

impl<'a, F: Float, A> Path<'a, F, A> {
    /// The queued changes on the indices `span` that the path jumps at, for frames of `grid`: their
    /// length and the hop between them. The path of a transport that stands has none.
    fn queued_jumps<'h>(
        self,
        span: Range<i64>,
        (length, hop): (usize, usize),
        hint: &'h mut usize,
    ) -> impl Iterator<Item = Jump> + use<'a, 'h, F, A> {
        let since = match self.anchor {
            Anchor::Standing(_) => None,
            Anchor::Rolled(roll) => Some(roll.since.get() as i64),
        };
        let frames = self.frame(span.start - 1)..self.frame(span.end.max(span.start));
        let changes = self.transport.spans(frames).skip(1);
        changes.filter_map(move |(change, _)| {
            let at = change.start.get() as i64 - since?;
            let mut sides = [State::default(); 2];
            self.place(at - 1, &mut sides, hint);
            let [prior, next] = &sides;
            let map = self.clip.map.as_ref();
            let jumps = prior.sounds && next.sounds && jumps(prior, next, map, length, hop);
            jumps.then_some(Jump { at, sides })
        })
    }
}

pub(crate) struct Vocoded<F: Float + FftFloat> {
    channels: ChannelCount,
    heads: [Head<F>; 2],
    /// The head whose side sounds, or is primed to.
    now: usize,
    /// The output frame the other head was switched away from at: it has the frames before it,
    /// which may be composed again.
    switched: Option<Frame>,
    /// The index of the jump ahead that the other head is primed for.
    prepared: Option<i64>,
    /// None until the path is looked along again: at the start, and after a change.
    scout: Option<Scout>,
    /// The frames ahead of what is composed that a jump is looked for.
    ahead: u64,
    /// A change took the path where the vocoder's frames cannot follow: they are bridged to it.
    moved: bool,
    length: usize,
    hop: usize,
    /// The frames from a hop edge of the node to its own.
    offset: u64,
    /// The frames from a bridge's start to where the vocoder takes over.
    bridge_frames: i64,
    bridge: Option<Bridge>,
    /// The positions a bridge reads, and the frames of the place it was moved from.
    bridged: Box<[PlaybackPosition]>,
    left: Box<[F]>,
    /// The frames a vocoder went on to under the start of a bridge.
    after: Box<[F]>,
    /// Whether what comes next has been looked for.
    aimed: bool,
    /// Of the path the scout looks along.
    hint: usize,
    late: CounterWriter<Losses>,
}

/// Whether the transients of `clip` are looked for.
fn detects<F: Float, A>(clip: &PreparedConfig<F, A>) -> bool {
    clip.vocoder_read_range
        .is_some_and(|read_range| read_range.has_transient_detector)
}

/// Whether frames `hop` apart, of `length` frames, follow a path moved under them by `moved` source
/// frames, at a speed of `step` since: whether the next one's step is at most a window and a frame
/// forward, and goes back no further than a hop, which is waited out.
fn follows(moved: f64, step: f64, length: usize, hop: usize) -> bool {
    let next = moved + step * hop as f64;
    // A frame of room for the rounding of both positions.
    next <= (length + 2) as f64 && next >= -(hop as f64)
}

/// Whether `next`, the frame after `prior`, is another side for frames `hop` apart of `length`
/// frames: another roll, or a jump of the position. A queued change of the tempo, the meter or the
/// loop that moves it by little is followed.
fn jumps(prior: &State, next: &State, map: Option<&ClipMap>, length: usize, hop: usize) -> bool {
    let followed = || {
        prior
            .moved_to(next)
            .is_some_and(|moved| follows(moved, next.step / COUNTS, length, hop))
    };
    (prior.sounds && next.sounds && next.located) || (prior.jumps_to(next, map) && !followed())
}

/// Whether the position, on `line` with `prior` the frame before, jumps onto `state` at `index`,
/// for frames `hop` apart of `length` frames.
fn jumps_off(
    prior: &State,
    line: &Line,
    state: &State,
    index: i64,
    map: Option<&ClipMap>,
    (length, hop): (usize, usize),
) -> bool {
    state.sounds
        && if prior.sounds {
            jumps(prior, state, map, length, hop)
        } else {
            (state.position as f64 / COUNTS - line.at(index)).abs() > 1.0
        }
}

/// A jump a head's path comes to.
#[derive(Clone, Copy)]
struct Jump {
    /// The first index of the new side.
    at: i64,
    /// The states of the path before it and on it.
    sides: [State; 2],
}

/// The path looked along for where it next jumps, ahead of the frames.
#[derive(Clone, Copy)]
struct Scout {
    /// The path it looks along.
    anchor: Anchor,
    /// The last index looked at, the state there and the line it is on.
    index: i64,
    state: State,
    line: Line,
    /// Whether it has sounded on the way: the clip's first sound is no jump, and the head that
    /// waits for it is primed there.
    sounded: bool,
    /// The index of the jump found.
    found: Option<i64>,
}

/// The chunks the path is looked along in a block beside those the block itself moves on by: what
/// is ahead is reached over a few blocks, at a small cost in each.
const SCOUTED: usize = 4;

/// Whether the time map of `clip` has more than one segment, between which it may jump.
fn warps<F: Float, A>(clip: &PreparedConfig<F, A>) -> bool {
    match &clip.map {
        None => false,
        Some(ClipMap::Seconds(map)) => map.segments().len() > 1,
        Some(ClipMap::Beats(map)) => map.segments().len() > 1,
    }
}

/// The clip and the source a frame of the vocoder is made from.
struct Source<'a, 'm, F: Float, M: Material<F>> {
    material: &'m mut M,
    path: Path<'a, F, M::Audio>,
}

/// Reads the source frames from `from` on into `out`, `frames` a channel.
fn window<F: Float, M: Material<F>>(
    source: &mut Source<'_, '_, F, M>,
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
        source.material.read_along(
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
}

/// One vocoder and what it has made. A clip has two, so that the one is primed for where the
/// position jumps to while the other sounds where it is.
struct Head<F: Float + FftFloat> {
    channels: ChannelCount,
    vocoder: PlacedVocoder<F>,
    detector: TransientDetector<F>,
    length: usize,
    hop: usize,
    /// The most turns the loop of a render takes: what the geometry gives. A loop that stops
    /// there leaves silence for the frames it did not make.
    render_turns: usize,
    anchor: Anchor,
    stage: Stage,
    /// The vocoder's output, planar at a stride of `capacity`: the frames `low..high` by index.
    raw: Box<[F]>,
    capacity: usize,
    low: i64,
    high: i64,
    /// Where the priming in hand starts, and the source position there.
    first: i64,
    first_position: i128,
    /// The index the path has been walked to, the state there and the line it is on.
    walked: i64,
    state: State,
    line: Line,
    /// The index at which the path was seen to jump from that line.
    jump: Option<Jump>,
    /// The position stated for the last frame.
    stated: Option<i64>,
    /// The source frames changes have moved the path under the clip by, past what the frames
    /// placed so far have taken: the next frame's step is that much longer, or shorter.
    drift: f64,
    /// The source frame the detector has read up to, the one a priming reads it to, and a place
    /// ahead of the frames with the position there.
    scanned: i64,
    need: i64,
    ahead: (i64, i64),
    transients: bool,
    window: Box<[F]>,
    positions: Box<[PlaybackPosition]>,
    missing: Box<[bool]>,
    states: Box<[State]>,
    hint: usize,
}

impl<F: Float + FftFloat> Head<F> {
    fn new(
        channels: ChannelCount,
        settings: &VocoderSettings,
        rate: SampleRate,
        offset: HopOffset,
    ) -> Self {
        let geometry = settings.geometry_at(rate);
        let length = geometry.geometry().length().get();
        let hop = geometry.geometry().hop().get();
        let capacity = (2 * AHEAD + 2 * hop).next_power_of_two();
        let width = channels.count();
        let zeros = |frames: usize| vec![F::ZERO; width * frames].into_boxed_slice();
        // A render is at most a margin past what is made and [`AHEAD`] long, and the frames that
        // lie over its first output, which finish none of it, are a window of hops.
        let margin = length + 2 * hop;
        Self {
            channels,
            vocoder: PlacedVocoder::new(channels, geometry, offset),
            detector: TransientDetector::new(channels, geometry),
            length,
            hop,
            render_turns: (margin + AHEAD + length) / hop + 2,
            anchor: Anchor::Standing(Beat::default()),
            stage: Stage::Idle,
            raw: zeros(capacity),
            capacity,
            low: 0,
            high: 0,
            first: 0,
            first_position: 0,
            walked: 0,
            state: State::default(),
            line: Line::default(),
            jump: None,
            stated: None,
            drift: 0.0,
            scanned: 0,
            need: 0,
            ahead: (0, 0),
            transients: true,
            window: zeros(length),
            positions: vec![PlaybackPosition::default(); length + 1].into_boxed_slice(),
            missing: vec![false; length].into_boxed_slice(),
            states: vec![State::default(); CHUNK].into_boxed_slice(),
            hint: 0,
        }
    }

    /// The signal past a frame's position and the output past its centre that transients are
    /// given within.
    fn margin(&self) -> i64 {
        (self.length + 2 * self.hop) as i64
    }

    /// The place of frame `index`, and the source position there: the line's, where the clip
    /// does not sound, and before the frame this head started on or from a jump it saw on, where
    /// the path is on another side of a jump.
    fn probe<A>(&mut self, path: Path<'_, F, A>, index: i64) -> (f64, f64) {
        let mut state = [State::default()];
        path.place(index, &mut state, &mut self.hint);
        let [state] = state;
        let other = index < self.first || self.is_past_jump(index);
        if state.sounds && index >= 0 && !other {
            (state.position as f64 / COUNTS, state.step / COUNTS)
        } else {
            (self.line.at(index), self.line.step)
        }
    }

    /// Whether the clip sounds at frame `index`.
    fn probe_sounds<A>(&mut self, path: Path<'_, F, A>, index: i64) -> bool {
        let mut state = [State::default()];
        path.place(index, &mut state, &mut self.hint);
        state[0].sounds
    }

    /// Starts a priming whose first output is at `index`, looking for transients if `looks`.
    /// Whether the clip sounds there.
    fn aim<A>(&mut self, path: Path<'_, F, A>, index: i64, looks: bool) -> bool {
        let mut state = [State::default()];
        path.place(index, &mut state, &mut self.hint);
        let [state] = state;
        self.stage = Stage::Idle;
        if !state.sounds {
            return false;
        }
        self.anchor = path.anchor;
        self.stage = Stage::Priming;
        (self.first, self.first_position) = (index, state.position);
        (self.low, self.high) = (index, index);
        (self.walked, self.state, self.line) = (index, state, Line::of(index, &state));
        (self.stated, self.jump, self.drift) = (None, None, 0.0);
        self.vocoder.start(index);
        self.look(looks && detects(path.clip));
        // The detector reads to what the last frame of the priming asks for before any runs.
        let length = self.length as i64;
        let from = self.line.at(index - length) - (self.length + self.hop) as f64;
        self.restart_detector(from.floor() as i64);
        let last = index + AHEAD as i64 + length / 2;
        // A map that jumps in what the priming reads is not followed there: the detector reads no
        // further than the fastest speed takes it.
        let furthest = self.scanned + detector_span(self.length, self.hop, FASTEST) as i64;
        self.need = self.needs(path, last).min(furthest);
        true
    }

    /// Has the vocoder keep transients, or not.
    fn look(&mut self, transients: bool) {
        self.transients = transients;
        self.vocoder.set_transients(if transients {
            Transients::Preserve
        } else {
            Transients::Off
        });
    }

    fn restart_detector(&mut self, from: i64) {
        self.detector.start(from);
        self.scanned = from;
    }

    /// The source frame the detector reads to before the frame centred on `centre` runs.
    fn needs<A>(&mut self, path: Path<'_, F, A>, centre: i64) -> i64 {
        let margin = self.margin();
        if self.jump.is_none() {
            self.look_for_jump(path, self.walked, centre + margin);
        }
        let (here, _) = self.probe(path, centre);
        let (there, _) = self.probe(path, centre + margin);
        self.ahead = (centre + margin, there.round() as i64);
        let need = there.max(here + margin as f64) + 2.0 * self.hop as f64;
        need.ceil() as i64
    }

    /// The hops the detector reads in one step, at a speed of `step`.
    fn hops_a_step(step: f64) -> usize {
        2 * (step.abs().ceil() as usize).clamp(1, FASTEST)
    }

    /// Reads the detector toward `need`, a step of hops at most, and gives the vocoder what it
    /// finds. Whether it got there.
    fn scan<M: Material<F>>(&mut self, source: &mut Source<'_, '_, F, M>, need: i64) -> bool {
        if !self.transients {
            return true;
        }
        let centre = self
            .vocoder
            .next_frame()
            .map_or(self.walked, |frame| frame.centre());
        let (hop, width) = (self.hop, self.channels.count());
        for _ in 0..Self::hops_a_step(self.line.step) {
            if self.scanned >= need {
                break;
            }
            let block = &mut self.window[..width * hop];
            window(
                source,
                self.scanned,
                &mut self.positions,
                &mut self.missing,
                self.channels,
                block,
            );
            self.scanned += hop as i64;
            let mut done = 0;
            // A call reads at least a frame of what it is given, so a hop of calls reads it all.
            for _ in 0..hop {
                if done == hop {
                    break;
                }
                let rest = Planes::with_stride(
                    &self.window[done..width * hop],
                    self.channels,
                    Samples::new(hop - done),
                    Samples::new(hop),
                );
                let Some(found) = rest.ok().and_then(|rest| self.detector.scan(rest).ok()) else {
                    break;
                };
                done += found.consumed.get();
                if let Some(onset) = found.onset {
                    let output = self.output_of(source.path, centre, onset);
                    // One too late, too close or past the room is read as ordinary sound.
                    let _ = self.vocoder.transient(output, onset);
                }
            }
        }
        self.scanned >= need
    }

    /// The index at which the path reaches the source frame `onset`, looked for from `near`.
    fn output_of<A>(&mut self, path: Path<'_, F, A>, near: i64, onset: i64) -> i64 {
        let mut index = near;
        for _ in 0..3 {
            let (position, step) = self.probe(path, index);
            if step.abs() < 1e-3 {
                break;
            }
            index += ((onset as f64 - position) / step).round() as i64;
        }
        index
    }

    /// Whether `index` is on the new side of the jump the path comes to.
    fn is_past_jump(&self, index: i64) -> bool {
        self.jump.is_some_and(|jump| index >= jump.at)
    }

    /// Takes a change that moved the path under the clip by `moved` source frames, at a speed of
    /// `step` since. Whether the frames can still follow it, with all that has moved since the last
    /// was placed: one they cannot is not counted in.
    fn moves(&mut self, moved: f64, step: f64) -> bool {
        let drift = self.drift + moved;
        let followed = follows(drift, step, self.length, self.hop);
        if followed {
            self.drift = drift;
        }
        followed
    }

    /// Looks for the first queued change after index `from`, as far as `to`, that the path jumps
    /// at.
    fn look_for_jump<A>(&mut self, path: Path<'_, F, A>, from: i64, to: i64) {
        let grid = (self.length, self.hop);
        let from = from.max(self.first);
        self.jump = path
            .queued_jumps(from + 1..to + 1, grid, &mut self.hint)
            .next();
    }

    /// Looks again for the jump the path comes to, after a change from index `from` on. One whose
    /// two sides are what they were is kept.
    fn look_again<A>(&mut self, path: Path<'_, F, A>, from: i64) {
        if let Some(jump) = self.jump {
            let mut sides = [State::default(); 2];
            path.place(jump.at - 1, &mut sides, &mut self.hint);
            let same = |(now, then): (&State, &State)| now.sounds_as(then);
            if sides.iter().zip(&jump.sides).all(same) {
                // One queued before it comes first.
                let to = jump.at - 1;
                self.look_for_jump(path, from, to);
                self.jump = self.jump.or(Some(jump));
                return;
            }
        }
        // As far as the path was walked, and as the detector was told of it.
        let to = self.ahead.0.max(self.walked + 1);
        self.look_for_jump(path, from, to);
        // The walk goes on from what the path is now where it got to, if that is no new side.
        if self.is_past_jump(self.walked) {
            return;
        }
        let mut state = [State::default()];
        path.place(self.walked, &mut state, &mut self.hint);
        [self.state] = state;
        if self.state.sounds {
            self.line = Line::of(self.walked, &self.state);
        }
    }

    /// Walks the path to `centre`. A jump on the way is not taken: from there the line runs on,
    /// which is the old side of it, and `jump` says where.
    fn walk<A>(&mut self, path: Path<'_, F, A>, centre: i64) {
        let map = path.clip.map.as_ref();
        // Bounded by the hop: a start leaves `walked` at the first output, before which the
        // first centres lie, and every frame after takes the centre a hop on, whatever index a
        // render asks for ([`goes_on`](Self::goes_on) lets it run a margin of frames to it).
        loop {
            let end = self.jump.map_or(centre, |jump| centre.min(jump.at - 1));
            if self.walked >= end {
                return;
            }
            let len = ((end - self.walked) as usize).min(CHUNK - 1);
            path.place(self.walked + 1, &mut self.states[..len], &mut self.hint);
            for k in 0..len {
                let state = self.states[k];
                let index = self.walked + 1 + k as i64;
                let grid = (self.length, self.hop);
                let step = state.step / COUNTS;
                let moved = self.state.moved_to(&state);
                if jumps_off(&self.state, &self.line, &state, index, map, grid)
                    || moved.is_some_and(|moved| !self.moves(moved, step))
                {
                    self.jump = Some(Jump {
                        at: index,
                        sides: [self.state, state],
                    });
                    self.walked = index - 1;
                    return;
                }
                if state.sounds {
                    self.line = Line::of(index, &state);
                }
                self.state = state;
            }
            self.walked += len as i64;
        }
    }

    /// Runs the next synthesis frame and takes what it finishes.
    fn frame<M: Material<F>>(&mut self, source: &mut Source<'_, '_, F, M>) {
        let Some(centre) = self.vocoder.next_frame().map(|frame| frame.centre()) else {
            self.take();
            return;
        };
        self.walk(source.path, centre);
        let path = self.line.at(centre).round() as i64;
        // A path behind what was stated is waited for. One more than a window and a frame past
        // it cannot be stated: changes that take it there are bridged.
        let position = self
            .stated
            .map_or(path, |last| path.clamp(last, last + self.length as i64 + 1));
        self.drift = (path - position) as f64;
        self.stated = Some(position);
        if self.stage == Stage::Primed && self.transients {
            let need = self.needs(source.path, centre);
            self.scan(source, need);
        }
        let Some(frame) = self.vocoder.next_frame() else {
            return;
        };
        // Not refused: the position is at or past the last one, and no more than a window and a
        // frame past it.
        let Ok(placed) = frame.at(position) else {
            return;
        };
        let from = placed.position() - (self.length / 2) as i64;
        window(
            source,
            from,
            &mut self.positions,
            &mut self.missing,
            self.channels,
            &mut self.window,
        );
        if let Ok(planes) = Planes::new(&self.window, self.channels) {
            // The window is of the vocoder's width and length.
            let _ = placed.analyse(planes);
        }
        self.take();
    }

    /// Takes the finished output into the ring.
    fn take(&mut self) {
        let stride = self.capacity;
        // What is ready is under a ring, so it is read in two pieces at most, where it wraps.
        for _ in 0..2 {
            let at = self.high.rem_euclid(stride as i64) as usize;
            let room = (stride - at).min(self.vocoder.ready().get());
            if room == 0 {
                break;
            }
            let out = PlanesMut::with_stride(
                &mut self.raw[at..],
                self.channels,
                Samples::new(room),
                Samples::new(stride),
            );
            let Some(read) = out.ok().and_then(|out| self.vocoder.read(out).ok()) else {
                break;
            };
            self.high += read.get() as i64;
        }
        self.low = self.low.max(self.high - stride as i64);
    }

    /// One step of a priming: a step of the detector's hops, or a frame.
    fn step<M: Material<F>>(&mut self, source: &mut Source<'_, '_, F, M>) {
        if self.stage != Stage::Priming {
            return;
        }
        if self.transients && self.scanned < self.need {
            self.scan(source, self.need);
            return;
        }
        self.frame(source);
        if self.high - self.first >= AHEAD as i64 {
            self.stage = Stage::Primed;
        }
    }

    /// Takes `steps` steps of a priming ahead, which waits for its pages.
    fn prime<M: Material<F>>(&mut self, material: &mut M, path: Path<'_, F, M::Audio>, steps: u64) {
        let rate = self.line.step.abs();
        if self.stage != Stage::Priming || !material.has(path.clip, self.first_position, rate) {
            return;
        }
        let mut source = Source { material, path };
        for _ in 0..steps {
            self.step(&mut source);
        }
    }

    /// Whether the output from `index` on, of the path at `position` there, is what the vocoder
    /// has or goes on to.
    fn goes_on(&self, anchor: Anchor, index: i64, position: i128) -> bool {
        let near = |from: i64, to: i64| (from..=to).contains(&index);
        let as_primed =
            index != self.first || (position - self.first_position).unsigned_abs() < (1u128 << 32);
        match (self.anchor, anchor) {
            // Primed for a roll that has now come: nothing of it has been heard.
            (Anchor::Standing(_), Anchor::Rolled(_)) => index == self.first && as_primed,
            (was, now) => {
                was == now
                    && near(self.low, self.high + self.margin())
                    && (self.stage != Stage::Priming || as_primed)
            }
        }
    }

    /// Writes to `out` the [`AHEAD`] frames from `index` on that the vocoder goes on to on the path
    /// it was on. Whether it was sounding there.
    fn keep_on<M: Material<F>>(
        &mut self,
        source: &mut Source<'_, '_, F, M>,
        index: i64,
        out: &mut [F],
    ) -> bool {
        let sounded = self.stage == Stage::Primed
            && self.anchor == source.path.anchor
            && self.first < index
            && (self.low..=self.high).contains(&index);
        if !sounded {
            return false;
        }
        self.make(source, index + AHEAD as i64);
        for (c, plane) in out.as_chunks_mut::<AHEAD>().0.iter_mut().enumerate() {
            let ring = &self.raw[c * self.capacity..(c + 1) * self.capacity];
            for (k, sample) in plane.iter_mut().enumerate() {
                let at = index + k as i64;
                *sample = if (self.low..self.high).contains(&at) {
                    ring[at.rem_euclid(self.capacity as i64) as usize]
                } else {
                    F::ZERO
                };
            }
        }
        true
    }

    /// Runs frames until what is made reaches `end`.
    fn make<M: Material<F>>(&mut self, source: &mut Source<'_, '_, F, M>, end: i64) {
        // Each turn finishes a hop, but for the first few after a start.
        for _ in 0..self.render_turns {
            if self.high >= end {
                break;
            }
            self.frame(source);
        }
    }

    /// Forgets the transients ahead where a change moved the path they were given for, though not
    /// what is read now: the detector looks again.
    fn check_ahead<A>(&mut self, transport: &Transport, clip: &PreparedConfig<F, A>) {
        if self.stage != Stage::Primed {
            return;
        }
        if detects(clip) != self.transients {
            self.transients = detects(clip);
            self.vocoder.set_transients(if self.transients {
                Transients::Preserve
            } else {
                Transients::Off
            });
            if let Some(stated) = self.stated.filter(|_| self.transients) {
                self.restart_detector(stated - (self.length + self.hop) as i64);
            }
            return;
        }
        if !self.transients {
            return;
        }
        let path = Path {
            transport,
            clip,
            anchor: self.anchor,
        };
        let (index, then) = self.ahead;
        let (now, _) = self.probe(path, index);
        if (now.round() as i64 - then).abs() > 1 {
            self.vocoder.set_transients(Transients::Off);
            self.vocoder.set_transients(Transients::Preserve);
            if let Some(stated) = self.stated {
                self.restart_detector(stated - (self.length + self.hop) as i64);
            }
            self.ahead = (index, now.round() as i64);
        }
    }
}

impl<F: Float + FftFloat> Vocoded<F> {
    pub(crate) fn new(
        channels: ChannelCount,
        settings: &VocoderSettings,
        rate: SampleRate,
        offset: HopOffset,
        late: CounterWriter<Losses>,
    ) -> Self {
        let geometry = settings.geometry_at(rate);
        let length = geometry.geometry().length().get();
        let hop = geometry.geometry().hop().get();
        // The frames over the first output composed ahead, `BRIDGE_STEPS` a hop.
        let over = (length + AHEAD - 2) / hop + 1;
        let head = || Head::new(channels, settings, rate, offset);
        Self {
            channels,
            heads: [head(), head()],
            now: 0,
            switched: None,
            prepared: None,
            scout: None,
            ahead: settings.read_range(true).priming_frames as u64 + 2 * hop as u64,
            moved: false,
            hint: 0,
            length,
            hop,
            offset: offset.frames(Samples::new(hop)).get() as u64,
            bridge_frames: (over.div_ceil(BRIDGE_STEPS) * hop) as i64,
            bridge: None,
            bridged: vec![PlaybackPosition::default(); AHEAD + 1].into_boxed_slice(),
            left: vec![F::ZERO; AHEAD * channels.count()].into_boxed_slice(),
            after: vec![F::ZERO; AHEAD * channels.count()].into_boxed_slice(),
            aimed: false,
            late,
        }
    }

    fn head(&mut self) -> &mut Head<F> {
        &mut self.heads[self.now]
    }

    fn spare(&mut self) -> &mut Head<F> {
        &mut self.heads[self.now ^ 1]
    }

    /// Forgets both heads and what they were for.
    fn drop_all(&mut self) {
        for head in &mut self.heads {
            head.stage = Stage::Idle;
        }
        (self.switched, self.prepared, self.bridge) = (None, None, None);
        (self.scout, self.moved, self.aimed) = (None, false, false);
    }

    /// Where the spare is primed for the jump onto `index`, the output frame `frame`, where the
    /// path of `anchor` reads `position`, it takes over from there.
    fn switch(&mut self, anchor: Anchor, index: i64, frame: Frame, position: i128) {
        if self.prepared != Some(index) {
            return;
        }
        let spare = self.spare();
        if spare.stage == Stage::Primed
            && spare.anchor == anchor
            && spare.first == index
            && (position - spare.first_position).unsigned_abs() < (1u128 << 32)
        {
            self.now ^= 1;
            self.switched = Some(frame);
            (self.prepared, self.bridge) = (None, None);
            self.moved = false;
        }
    }

    /// Bridges from `index`, where the path reads source frame `position`, and primes for where
    /// the vocoder takes over.
    fn start_bridge<A>(&mut self, path: Path<'_, F, A>, index: i64, position: i128) {
        let join = index + self.bridge_frames;
        // A vocoder that took over shortly before a jump would be left there unprimed for it:
        // the bridge goes on instead.
        let short = self.jumps_soon_after(path, join);
        let head = self.head();
        let primes = !short && head.aim(path, join, false);
        head.anchor = path.anchor;
        self.moved = false;
        self.bridge = Some(Bridge {
            anchor: path.anchor,
            from: index,
            position: (position >> 32) as i64,
            next: (index, position),
            join: primes.then_some(join),
            left: None,
            after: None,
            relaid: false,
        });
        self.late.add(Losses::lost(1));
    }

    /// Whether the path jumps after `index` sooner than a priming takes: playback wraps, or a
    /// queued change moves it. It asks of the path: a loop that is set and that playback is past,
    /// or far from, answers no.
    fn jumps_soon_after<A>(&mut self, path: Path<'_, F, A>, index: i64) -> bool {
        let (from, to) = (index + 1, index + 1 + self.ahead as i64);
        let mut spans = path.transport.spans(path.frame(from)..path.frame(to));
        let grid = (self.length, self.hop);
        spans.any(|(span, now)| now.jumps_between(span.start, span.end).total() > 0)
            || path
                .queued_jumps(from..to, grid, &mut self.hint)
                .next()
                .is_some()
    }

    /// Writes to `out` the source read at unit step from `from`, an index and the source frame
    /// there, over the indices of `side`.
    fn read<M: Material<F>>(
        &mut self,
        source: &mut Source<'_, '_, F, M>,
        side: &Side<'_, F, M::Audio>,
        index: i64,
        from: (i64, i64),
        out: &mut [F],
        missing: &mut [bool],
    ) {
        let len = out.len() / self.channels.count();
        // The flags of `missing` count nothing. A frame is counted as missing where the pages
        // about its path are not in, and is then silent; a bridge is read within those, its
        // frames being no further from the path than the windows of a vocoder reach.
        for (i, position) in self.bridged[..=len].iter_mut().enumerate() {
            let frame = from.1 + (index - from.0) + i as i64;
            *position = PlaybackPosition::new(i128::from(frame) << 32);
        }
        let clip = source.path.clip;
        let reader = if side.run_on {
            &clip.reader_to_file_end
        } else {
            &clip.reader
        };
        let read = PlanesMut::new(out, self.channels).is_ok_and(|mut planes| {
            source.material.read_along(
                &clip.audio,
                reader,
                Interpolation::CubicHermite,
                &self.bridged[..=len],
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
    fn prepare<M: Material<F>>(
        &mut self,
        material: &mut M,
        block: &Block<'_, F, M::Audio>,
        clip: &PreparedConfig<F, M::Audio>,
    ) -> bool {
        let next = block.from + block.frames;
        let now = block.transport.at(next);
        let Some(roll) = Roll::of(now) else {
            return false;
        };
        let anchor = Anchor::Rolled(roll);
        // The first index not composed for good: those from it on are composed ahead.
        let emitted = next.get() as i64 - roll.since.get() as i64;
        let composed = emitted + AHEAD as i64;
        let horizon = composed + self.ahead as i64;
        // The spare has the frames before a switch until they are out.
        if self.switched.is_some_and(|at| next < at) {
            return false;
        }
        self.switched = None;
        if self.prepared.is_some_and(|at| at < emitted) {
            self.prepared = None;
        }
        // Past the horizon nothing is prepared.
        let end = Frame::new(roll.since.get().saturating_add_signed(horizon + 1));
        let queued = self.queued_jump(block, clip, roll, next..end);
        let path = Path {
            transport: block.transport,
            clip,
            anchor,
        };
        // A clip that is silent is primed for what comes by where it next sounds.
        // Between the queued changes a path jumps at a loop's wrap or at a jump of the time map,
        // and nowhere else.
        let may_jump = now.loop_region().is_some() || warps(clip);
        let looks = may_jump && !block.free;
        let found = match looks {
            true => self.scout(path, composed, horizon, block.frames),
            false => {
                self.scout = None;
                None
            }
        };
        let target = match (queued, found) {
            (Some((after, seek)), found) if found.is_none_or(|at| seek <= at) => {
                Some((after, seek))
            }
            (_, found) => found.map(|at| (anchor, at)),
        };
        let looked = !looks || self.scout.is_none_or(|scout| scout.index >= horizon);
        let Some((anchor, index)) = target else {
            if looked {
                self.prepared = None;
            }
            return false;
        };
        let path = Path { anchor, ..path };
        let steps = self.edges(block.from, block.frames);
        let (before, detects) = (self.prepared, detects(clip));
        let spare = self.spare();
        let kept = before == Some(index)
            && spare.stage != Stage::Idle
            && spare.transients == detects
            && (spare.anchor == anchor || block.published)
            && (!block.published || {
                let (position, _) = spare.probe(path, index);
                (position - spare.first_position as f64 / COUNTS).abs() < 1.0
            });
        if kept {
            spare.anchor = anchor;
        } else if !spare.aim(path, index, true) {
            self.prepared = None;
            return false;
        }
        spare.prime(material, path, steps);
        let priming = spare.stage == Stage::Priming;
        self.prepared = Some(index);
        priming && block.free
    }

    /// The first change queued in `frames`, from where `roll` is in force, that the path jumps at:
    /// its index and what it counts from. None where a stop comes first: what a start after it
    /// brings is primed for once the transport stands.
    fn queued_jump<A>(
        &mut self,
        block: &Block<'_, F, A>,
        clip: &PreparedConfig<F, A>,
        roll: Roll,
        frames: Range<Frame>,
    ) -> Option<(Anchor, i64)> {
        let from = frames.start;
        let path = Path {
            transport: block.transport,
            clip,
            anchor: Anchor::Rolled(roll),
        };
        for (span, then) in block.transport.spans(frames).skip(1) {
            let at = span.start;
            let index = at.get() as i64 - roll.since.get() as i64;
            let then = Roll::of(then)?;
            if then == roll {
                let grid = (self.length, self.hop);
                let mut here = path.queued_jumps(index..index + 1, grid, &mut self.hint);
                if here.next().is_some() {
                    return Some((path.anchor, index));
                }
                continue;
            }
            // The other head of a silent clip is primed for its next sound, whichever roll that
            // is of.
            let sounds_before =
                || next_sound(block.transport, clip, from).is_some_and(|(sounds, _)| sounds < at);
            let seeks = then.since == roll.since && (!block.free || sounds_before());
            return seeks.then_some((Anchor::Rolled(then), index));
        }
        None
    }

    /// The index of the first jump of the path after `composed`, as far as `horizon`, looked for
    /// after a block of `frames` frames.
    fn scout<A>(
        &mut self,
        path: Path<'_, F, A>,
        composed: i64,
        horizon: i64,
        frames: Samples,
    ) -> Option<i64> {
        let mut scout = match self.scout.filter(|scout| scout.anchor == path.anchor) {
            Some(mut scout) => {
                // Past the jump found, it looks on from there.
                if scout.found.is_some_and(|at| at < composed) {
                    scout.found = None;
                }
                scout
            }
            None => {
                // From the last frame emitted, so that a jump among the frames composed ahead is
                // one found.
                let index = composed - AHEAD as i64 - 1;
                let mut state = [State::default()];
                path.place(index, &mut state, &mut self.hint);
                let [state] = state;
                Scout {
                    anchor: path.anchor,
                    index,
                    state,
                    line: Line::of(index, &state),
                    sounded: state.sounds,
                    found: None,
                }
            }
        };
        let map = path.clip.map.as_ref();
        let mut states = [State::default(); CHUNK];
        for _ in 0..frames.get() / CHUNK + SCOUTED {
            if scout.found.is_some() || scout.index >= horizon {
                break;
            }
            let len = ((horizon - scout.index) as usize).min(CHUNK);
            path.place(scout.index + 1, &mut states[..len], &mut self.hint);
            for state in &states[..len] {
                let index = scout.index + 1;
                scout.index = index;
                let grid = (self.length, self.hop);
                let jumps =
                    scout.sounded && jumps_off(&scout.state, &scout.line, state, index, map, grid);
                if state.sounds {
                    scout.line = Line::of(index, state);
                    scout.sounded = true;
                }
                scout.state = *state;
                if jumps {
                    scout.found = Some(index);
                    break;
                }
            }
        }
        self.scout = Some(scout);
        scout.found
    }

    /// The next index the clip sounds at from `after` on, by the transport and its queued changes.
    /// Where it sounds nowhere and the transport comes to stand, the one it sounds at if it plays
    /// from there.
    fn target<A>(
        transport: &Transport,
        clip: &PreparedConfig<F, A>,
        after: Frame,
    ) -> Option<(Anchor, i64)> {
        if let Some((sounds, now)) = next_sound(transport, clip, after) {
            let roll = Roll::of(now)?;
            let index = sounds.get().saturating_sub(roll.since.get()) as i64;
            return Some((Anchor::Rolled(roll), index));
        }
        let last = transport.at(Frame::new(u64::MAX));
        let Playback::Stopped { beat } = last.playback() else {
            return None;
        };
        let mut view = last.tempo_map().view(last.sample_rate());
        let now = view.seconds_at(beat).get();
        let start = view.seconds_at(clip.start).get();
        let frames = ((start - now) * last.sample_rate().get() - 1e-6).ceil();
        Some((Anchor::Standing(beat), frames.max(0.0) as i64))
    }

    /// The hop edges of the node's own grid that a block crosses.
    fn edges(&self, from: Frame, frames: Samples) -> u64 {
        let edge = |frame: u64| frame.saturating_add(self.offset) / self.hop as u64;
        edge(from.get().saturating_add(frames.get() as u64)) - edge(from.get())
    }
}

impl<F, M> Engine<F, M> for Vocoded<F>
where
    F: Float + FftFloat,
    M: Material<F>,
{
    const BOUND_TO_A_ROLL: bool = true;

    fn jumps(&self, prior: &State, next: &State, map: Option<&ClipMap>, at: Frame) -> bool {
        // A vocoder's side ends at every jump: the frames after it are another vocoder's, or
        // the source's under a bridge. So it does where small moves add up to one.
        let head = &self.heads[self.now];
        let added_up = || match (head.anchor, head.jump) {
            (Anchor::Rolled(roll), Some(jump)) => {
                at.get() as i64 - roll.since.get() as i64 == jump.at
            }
            _ => false,
        };
        jumps(prior, next, map, self.length, self.hop) || prior.sounds && next.sounds && added_up()
    }

    fn changed(
        &mut self,
        transport: &Transport,
        clip: Option<&PreparedConfig<F, M::Audio>>,
        from: Frame,
        then: &State,
        now: &State,
    ) {
        for head in &mut self.heads {
            let anchor = head.anchor;
            match (clip, anchor) {
                (Some(clip), Anchor::Rolled(roll)) => {
                    let path = Path {
                        transport,
                        clip,
                        anchor,
                    };
                    head.look_again(path, from.get() as i64 - roll.since.get() as i64);
                }
                _ => head.jump = None,
            }
        }
        // One that is where it was has moved nothing.
        if then.sounds && now.sounds && !then.reads_as(now) {
            let moved = (now.position - then.position) as f64 / COUNTS;
            // The frame is of the head from before a jump that has not come out.
            let before = self.switched.is_some_and(|at| from < at);
            let head = &mut self.heads[self.now ^ usize::from(before)];
            if !head.moves(moved, now.step / COUNTS) {
                self.moved = true;
            }
        }
    }

    fn composes_again(&mut self, from: Frame) {
        // What was taken over for a jump that has not come out is looked at anew: the frames
        // before it are the other head's again.
        if self.switched.is_some_and(|at| from < at) {
            self.prepared = Some(self.head().first);
            self.now ^= 1;
            self.switched = None;
        }
    }

    fn relaid(&mut self) {
        if let Some(bridge) = &mut self.bridge {
            bridge.relaid = true;
        }
    }

    fn broken(&mut self) {
        self.head().stage = Stage::Idle;
        (self.switched, self.bridge) = (None, None);
    }

    fn replaced(&mut self) {
        self.drop_all();
    }

    fn render(
        &mut self,
        material: &mut M,
        side: Side<'_, F, M::Audio>,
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
        let anchor = Anchor::Rolled(roll);
        let index = side.first.get() as i64 - roll.since.get() as i64;
        let mut source = Source {
            material,
            path: Path {
                transport: side.transport,
                clip: side.clip,
                anchor,
            },
        };
        let position = side.positions[0].get();
        if !side.run_on {
            self.switch(anchor, index, side.first, position);
        }
        // The frames before a switch are the other head's, and so is what is run on from it.
        let now = match self.switched {
            Some(at) if side.first < at || side.run_on && side.first == at => self.now ^ 1,
            _ => self.now,
        };
        let current = now == self.now;
        // A bridge in hand goes on for its roll. Past where the vocoder took over, and past what
        // may be composed again, it is done; so it is once the vocoder has taken over where the
        // path moves, which is then a move of the vocoder's and starts a bridge of its own. One
        // the voice crossfades away from is done with the vocoder still fading in.
        let moved = self.moved || self.heads[now].is_past_jump(index);
        let over = AHEAD as i64
            * match (current && !side.run_on, side.spliced, moved) {
                (true, true, _) => 0,
                (true, false, true) => 1,
                _ => 3,
            };
        let done = |join: i64| index >= join + over;
        self.bridge = self
            .bridge
            .filter(|bridge| bridge.anchor == anchor && !bridge.join.is_some_and(done));
        if let Some(mut bridge) = self.bridge.filter(|_| !side.run_on && current) {
            // A move while the vocoder fades in is its own, once it has.
            let taken_over = bridge.join.is_some_and(|join| index >= join);
            self.moved &= taken_over;
            if side.spliced {
                (bridge.left, bridge.after) = (None, None);
            }
            let (next, expected) = bridge.next;
            // Frames composed again are a change's. The source is not placed anew for each, as
            // changes closer than a splice is long would leave nothing but splices, at neither
            // the source's pitch nor its level. It reads on from its place until it has for a
            // bridge's length, or the path is further from it than it covers in one, and in one
            // at unit step where it is slower.
            let lag = (position >> 32) as i64 - (bridge.position + index - bridge.from);
            let speed =
                (side.positions[len].get() - position).unsigned_abs() as f64 / COUNTS / len as f64;
            let spent = index >= bridge.from + self.bridge_frames
                || lag.unsigned_abs() > (self.bridge_frames as f64 * speed.max(1.0)) as u64;
            // Composed past where it left off, or with the path jumped there: a wrap, a jump of
            // the map.
            let jumped =
                index > next || index == next && (position - expected).unsigned_abs() > 1u128 << 32;
            // Nor has a place frames from before it was placed: after a wrap, say.
            let before = index < bridge.from;
            let again = index != next || jumped || bridge.relaid;
            if jumped || before || bridge.relaid || index < next && spent {
                bridge.relaid = false;
                bridge.place(index, position, side.spliced);
            }
            self.bridge = Some(bridge);
            // Where the path moved what it primes for, it primes anew.
            let moved = again
                && !taken_over
                && bridge.join.is_some_and(|join| {
                    let head = self.head();
                    if head.is_past_jump(index) {
                        return true;
                    }
                    let (there, _) = head.probe(source.path, join);
                    (there - head.first_position as f64 / COUNTS).abs() > 1.0
                });
            if moved {
                let join = index + self.bridge_frames;
                bridge.join = (!self.jumps_soon_after(source.path, join)
                    && self.heads[now].aim(source.path, join, false))
                .then_some(join);
                self.heads[now].anchor = anchor;
                self.bridge = Some(bridge);
            }
            // No jump comes soon any more: the loop is off, or longer, or past, or a change is.
            let join = index + self.bridge_frames;
            if bridge.join.is_none()
                && !self.jumps_soon_after(source.path, join)
                && self.heads[now].probe_sounds(source.path, join)
            {
                bridge.place(index, position, false);
                bridge.join = self.heads[now]
                    .aim(source.path, join, false)
                    .then_some(join);
                self.bridge = Some(bridge);
            }
        }
        let head = &mut self.heads[now];
        let follows = head.stage == Stage::Primed
            && head.goes_on(anchor, index, position)
            && !(current && !side.run_on && self.moved)
            && (side.run_on || !head.is_past_jump(index));
        if self.bridge.is_none() || !current {
            if follows {
                head.anchor = anchor;
            } else if side.run_on {
                // A run on is of frames the vocoder has made: without them it is silent.
                return silence(out);
            } else {
                let after = !side.spliced && head.keep_on(&mut source, index, &mut self.after);
                self.start_bridge(source.path, index, position);
                if let Some(bridge) = self.bridge.as_mut().filter(|_| after) {
                    bridge.after = Some(index);
                }
            }
        }
        self.aimed = false;
        let end = index + len as i64;
        if let Some(mut bridge) = self.bridge.filter(|_| current) {
            // The priming goes on by the hops of what is composed, once its pages are in.
            let steps = BRIDGE_STEPS as u64 * self.edges(side.first, Samples::new(len));
            let head = &mut self.heads[now];
            let rate = head.line.step.abs();
            if head.stage == Stage::Priming
                && source
                    .material
                    .has(source.path.clip, head.first_position, rate)
            {
                for _ in 0..steps {
                    head.step(&mut source);
                }
            }
            // Not ready where it was to take over, as with pages late: it is primed for a frame
            // further on, so that no block makes up what is left. The source read meanwhile is
            // moved to the path's place, which the pages of a source follow.
            if let Some(join) = bridge.join
                && self.heads[now].stage != Stage::Primed
                && end > join
            {
                let further = index + self.bridge_frames;
                bridge.join = self.heads[now]
                    .aim(source.path, further, false)
                    .then_some(further);
                bridge.place(index, position, false);
                self.heads[now].anchor = anchor;
                self.bridge = Some(bridge);
            }
            let head = &mut self.heads[now];
            let takes_over = bridge
                .join
                .filter(|&join| head.stage == Stage::Primed && end > join);
            if let Some(join) = takes_over {
                // From here the vocoder looks for transients again.
                if !head.transients && detects(source.path.clip) {
                    head.look(true);
                    let at = head.stated.unwrap_or(bridge.position + join - bridge.from);
                    head.restart_detector(at - (head.length + head.hop) as i64);
                }
                head.make(&mut source, end);
            }
            if !side.run_on {
                bridge.next = (end, side.positions[len].get());
                self.bridge = Some(bridge);
            }
            let out = &mut out[..width * len];
            let from = (bridge.from, bridge.position);
            self.read(&mut source, &side, index, from, out, missing);
            if let Some((from, position, moved)) = bridge.left
                && index < moved + AHEAD as i64
            {
                let mut left = core::mem::take(&mut self.left);
                let old = &mut left[..width * len];
                self.read(&mut source, &side, index, (from, position), old, missing);
                for (old, new) in old.chunks_exact(len).zip(out.chunks_exact_mut(len)) {
                    for (k, (old, new)) in old.iter().zip(new).enumerate() {
                        let gain = faded(index + k as i64, moved);
                        *new = *old + (*new - *old) * F::from_design(gain);
                    }
                }
                self.left = left;
            }
            if let Some(join) = takes_over {
                let head = &self.heads[now];
                let stride = head.capacity;
                for c in 0..width {
                    let ring = &head.raw[c * stride..(c + 1) * stride];
                    for (k, sample) in out[c * len..(c + 1) * len].iter_mut().enumerate() {
                        let at = index + k as i64;
                        if at >= join && (head.low..head.high).contains(&at) {
                            let gain = faded(at, join);
                            let new = ring[at.rem_euclid(stride as i64) as usize];
                            *sample += (new - *sample) * F::from_design(gain);
                        }
                    }
                }
            }
            if let Some(from) = bridge.after {
                let begun = usize::try_from(index - from).unwrap_or(AHEAD).min(AHEAD);
                let old = self.after.as_chunks::<AHEAD>().0.iter();
                for (old, new) in old.zip(out.chunks_exact_mut(len)) {
                    for (k, (old, new)) in old[begun..].iter().zip(new).enumerate() {
                        let gain = faded(index + k as i64, from);
                        *new = *old + (*new - *old) * F::from_design(gain);
                    }
                }
            }
            return;
        }
        let head = &mut self.heads[now];
        head.make(&mut source, end);
        let stride = head.capacity;
        for c in 0..width {
            let ring = &head.raw[c * stride..(c + 1) * stride];
            for (k, sample) in out[c * len..(c + 1) * len].iter_mut().enumerate() {
                let at = index + k as i64;
                *sample = if (head.low..head.high).contains(&at) {
                    ring[at.rem_euclid(stride as i64) as usize]
                } else {
                    F::ZERO
                };
            }
        }
    }

    fn advance(&mut self, material: &mut M, block: Block<'_, F, M::Audio>) -> bool {
        let Some(clip) = block.clip else {
            self.drop_all();
            return true;
        };
        if block.published {
            self.aimed = false;
            self.scout = None;
            self.head().check_ahead(block.transport, clip);
        }
        let spared = self.prepare(material, &block, clip);
        if self.bridge.is_some() {
            if !block.free {
                return self.head().stage == Stage::Primed;
            }
            self.bridge = None;
        }
        if !block.free {
            return self.head().stage == Stage::Primed;
        }
        if !self.aimed {
            self.aimed = true;
            let composed = block.from + block.frames + Samples::new(AHEAD);
            let target = Self::target(block.transport, clip, composed);
            let head = self.head();
            let kept = target.is_some_and(|(anchor, index)| {
                // A priming made standing is that of the roll that comes: nothing of it was heard.
                let same_count = anchor == head.anchor
                    || matches!(
                        (head.anchor, anchor),
                        (Anchor::Standing(_), Anchor::Rolled(_))
                    );
                head.stage != Stage::Idle
                    && same_count
                    && index == head.first
                    && detects(clip) == head.transients
                    && {
                        let path = Path {
                            transport: block.transport,
                            clip,
                            anchor,
                        };
                        let (position, _) = head.probe(path, index);
                        (position - head.first_position as f64 / COUNTS).abs() < 1.0
                    }
            });
            if let Some((anchor, _)) = target.filter(|_| kept) {
                head.anchor = anchor;
            }
            if !kept {
                head.stage = Stage::Idle;
                if let Some((anchor, index)) = target {
                    let path = Path {
                        transport: block.transport,
                        clip,
                        anchor,
                    };
                    head.aim(path, index, true);
                }
            }
        }
        let anchor = self.head().anchor;
        let steps = self.edges(block.from, block.frames);
        let path = Path {
            transport: block.transport,
            clip,
            anchor,
        };
        let head = self.head();
        head.prime(material, path, steps);
        // A clip that is silent, and priming for what a queued seek brings, is not ready to sleep.
        head.stage != Stage::Priming && !spared
    }

    fn clear(&mut self) {
        self.drop_all();
    }
}
