//! The engine of a stretched clip: a phase vocoder over the clip's path.
//!
//! The vocoder's output index 0 is the frame the transport rolled from, so its hop grid, and what
//! it renders, depend on neither the block length nor how long before the roll it was primed.
//! Priming is a cost that is spread, never a difference in what is heard: what was not done in
//! time is done in the block that needs it, with the same frames.

use crate::handle::Prepared;
use crate::material::Material;
use crate::place::{State, next_sound, place, place_from};
use crate::processor::{AHEAD, Block, Engine, Side};
use crate::settings::{FASTEST, VocoderSettings, detector_span};
use crate::value::ClipMap;
use tutti_buffers::{ChannelCount, Float, Planes, PlanesMut};
use tutti_dsp_sample::{Interpolation, PlaybackPosition};
use tutti_dsp_stft::{FftFloat, PlacedVocoder, TransientDetector, Transients};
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
    /// The frame a rolling transport rolled from.
    Rolled(u64),
}

/// The place of one frame of the path, as the clip and the transport give it.
struct Path<'a, F: Float, A> {
    transport: &'a Transport,
    clip: &'a Prepared<F, A>,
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
    fn place(&self, index: i64, states: &mut [State], hint: &mut usize) {
        let index = index.max(0) as u64;
        match self.anchor {
            Anchor::Standing(beat) => {
                place_from(self.transport, self.clip, beat, index, states, hint);
            }
            Anchor::Rolled(roll) => {
                let from = Frame::new(roll.saturating_add(index));
                place(self.transport, Some(self.clip), from, states, hint);
            }
        }
    }
}

pub(crate) struct Vocoded<F: Float + FftFloat> {
    channels: ChannelCount,
    vocoder: PlacedVocoder<F>,
    detector: TransientDetector<F>,
    length: usize,
    hop: usize,
    /// The frames from a hop edge of the node to its own.
    offset: u64,
    /// The most turns the loop of a render, and that of a priming done at once, take: what the
    /// geometry gives. A loop that stops there leaves silence for the frames it did not make.
    render_turns: usize,
    priming_turns: usize,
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
    /// The position stated for the last frame.
    stated: Option<i64>,
    /// The source frame the detector has read up to, the one a priming reads it to, and a place
    /// ahead of the frames with the position there.
    scanned: i64,
    need: i64,
    ahead: (i64, i64),
    transients: bool,
    /// The next frame takes the path where it now is: the clip's place moved under it.
    jump: bool,
    /// Whether what comes next has been looked for.
    aimed: bool,
    window: Box<[F]>,
    positions: Box<[PlaybackPosition]>,
    missing: Box<[bool]>,
    states: Box<[State]>,
    hint: usize,
    late: CounterWriter<Losses>,
    jumps: CounterWriter<Losses>,
}

/// Whether the transients of `clip` are looked for.
fn detects<F: Float, A>(clip: &Prepared<F, A>) -> bool {
    clip.reach.is_some_and(|reach| reach.detects)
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

impl<F: Float + FftFloat> Vocoded<F> {
    pub(crate) fn new(
        channels: ChannelCount,
        settings: &VocoderSettings,
        rate: SampleRate,
        late: CounterWriter<Losses>,
        jumps: CounterWriter<Losses>,
    ) -> Self {
        let geometry = settings.geometry(rate);
        let length = geometry.geometry().length().get();
        let hop = geometry.geometry().hop().get();
        let capacity = (2 * AHEAD + 2 * hop).next_power_of_two();
        let width = channels.count();
        let zeros = |frames: usize| vec![F::ZERO; width * frames].into_boxed_slice();
        // A render is at most a margin past what is made and [`AHEAD`] long, and the frames that
        // lie over its first output, which finish none of it, are a window of hops. A priming is a
        // step a hop of what the detector reads, then the frames over a window and `AHEAD`.
        let margin = length + 2 * hop;
        let render_turns = (margin + AHEAD + length) / hop + 2;
        let priming_turns = detector_span(length, hop, FASTEST) / hop + (length + AHEAD) / hop + 4;
        Self {
            channels,
            vocoder: PlacedVocoder::new(channels, geometry, settings.offset()),
            detector: TransientDetector::new(channels, geometry),
            length,
            hop,
            render_turns,
            priming_turns,
            offset: settings.offset().frames(Samples::new(hop)).get() as u64,
            anchor: Anchor::Rolled(0),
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
            stated: None,
            scanned: 0,
            need: 0,
            ahead: (0, 0),
            transients: true,
            jump: false,
            aimed: false,
            window: zeros(length),
            positions: vec![PlaybackPosition::default(); length + 1].into_boxed_slice(),
            missing: vec![false; length].into_boxed_slice(),
            states: vec![State::default(); CHUNK].into_boxed_slice(),
            hint: 0,
            late,
            jumps,
        }
    }

    /// The signal past a frame's position and the output past its centre that transients are
    /// given within.
    fn margin(&self) -> i64 {
        (self.length + 2 * self.hop) as i64
    }

    /// The place of frame `index`, and the source position there: the line's, where the clip
    /// does not sound.
    fn probe<A>(&mut self, path: Path<'_, F, A>, index: i64) -> (f64, f64) {
        let mut state = [State::default()];
        path.place(index, &mut state, &mut self.hint);
        let [state] = state;
        if state.sounds && index >= 0 {
            (state.position as f64 / COUNTS, state.step / COUNTS)
        } else {
            (self.line.at(index), self.line.step)
        }
    }

    /// Starts a priming whose first output is at `index`. Whether the clip sounds there.
    fn aim<A>(&mut self, path: Path<'_, F, A>, index: i64) -> bool {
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
        (self.stated, self.jump) = (None, false);
        self.vocoder.start(index);
        self.transients = detects(path.clip);
        self.vocoder.set_transients(if self.transients {
            Transients::Preserve
        } else {
            Transients::Off
        });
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

    fn restart_detector(&mut self, from: i64) {
        self.detector.start(from);
        self.scanned = from;
    }

    /// The source frame the detector reads to before the frame centred on `centre` runs.
    fn needs<A>(&mut self, path: Path<'_, F, A>, centre: i64) -> i64 {
        let margin = self.margin();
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

    /// Walks the path to `centre`. Whether it jumped on the way.
    fn walk<A>(&mut self, path: Path<'_, F, A>, centre: i64) -> bool {
        let mut jumped = false;
        let map = path.clip.map.as_ref();
        // Bounded by the hop: a start leaves `walked` at the first output, before which the
        // first centres lie, and every frame after takes the centre a hop on, whatever index a
        // render asks for ([`goes_on`](Self::goes_on) lets it run a margin of frames to it).
        while self.walked < centre {
            let len = ((centre - self.walked) as usize).min(CHUNK - 1);
            path.place(self.walked + 1, &mut self.states[..len], &mut self.hint);
            for k in 0..len {
                let state = self.states[k];
                let index = self.walked + 1 + k as i64;
                if state.sounds {
                    let prior = self.state;
                    jumped |= if prior.sounds {
                        prior.jumps_to(&state, map)
                    } else {
                        (state.position as f64 / COUNTS - self.line.at(index)).abs() > 1.0
                    };
                    self.line = Line::of(index, &state);
                }
                self.state = state;
            }
            self.walked += len as i64;
        }
        jumped
    }

    /// Runs the next synthesis frame and takes what it finishes.
    fn frame<M: Material<F>>(&mut self, source: &mut Source<'_, '_, F, M>) {
        let Some(centre) = self.vocoder.next_frame().map(|frame| frame.centre()) else {
            self.take();
            return;
        };
        let moved = std::mem::take(&mut self.jump);
        let jumped = self.walk(source.path, centre) || moved;
        let mut position = self.line.at(centre).round() as i64;
        if let Some(last) = self.stated {
            // A step past a window and a frame is a jump too: a tempo far faster.
            if jumped || position - last > self.length as i64 + 1 {
                self.vocoder.relocate();
                if self.stage == Stage::Primed {
                    self.jumps.add(Losses::lost(1));
                }
                self.restart_detector(position - (self.length + self.hop) as i64);
            } else {
                // A tempo change can put the path behind what was stated: it waits there.
                position = position.max(last);
            }
        }
        self.stated = Some(position);
        if self.stage == Stage::Primed && self.transients {
            let need = self.needs(source.path, centre);
            self.scan(source, need);
        }
        let Some(frame) = self.vocoder.next_frame() else {
            return;
        };
        // Not refused: a position behind the last one or over a window and a frame past it
        // relocated above or was raised to the last one.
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

    fn finish<M: Material<F>>(&mut self, source: &mut Source<'_, '_, F, M>) {
        // Each step reads a hop on or runs a frame, so these are all a priming has.
        for _ in 0..self.priming_turns {
            self.step(source);
        }
        // Not reached with a step left: were it, the frames not made would be silent.
        if self.stage == Stage::Priming {
            self.stage = Stage::Primed;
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

    fn anchor_of(transport: &Transport) -> Option<(Anchor, u64)> {
        transport
            .roll_frame()
            .map(|roll| (Anchor::Rolled(roll.get()), roll.get()))
    }

    /// The next index the clip sounds at from a transport that is not rolling yet or from
    /// `after` on one that is.
    fn target<A>(
        transport: &Transport,
        clip: &Prepared<F, A>,
        after: Frame,
    ) -> Option<(Anchor, i64)> {
        match transport.playback() {
            Playback::Playing { .. } => {
                let (anchor, roll) = Self::anchor_of(transport)?;
                let sounds = next_sound(transport, clip, after)?;
                Some((anchor, sounds.get().saturating_sub(roll) as i64))
            }
            Playback::Stopped { beat } => {
                let view = transport.tempo_map().view(transport.rate());
                let mut view = view;
                let now = view.seconds_at(beat).get();
                let start = view.seconds_at(clip.start).get();
                let frames = ((start - now) * transport.rate().get() - 1e-6).ceil();
                Some((Anchor::Standing(beat), frames.max(0.0) as i64))
            }
        }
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

    fn jumps(prior: &State, next: &State, _: Option<&ClipMap>) -> bool {
        prior.sounds != next.sounds
    }

    fn changed(&mut self, then: &State, now: &State) {
        if then.sounds && now.sounds && !then.reads_as(now) {
            self.jump = true;
        }
    }

    fn replaced(&mut self) {
        self.stage = Stage::Idle;
        self.aimed = false;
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
        let Some((anchor, roll)) = Self::anchor_of(side.transport) else {
            return silence(out);
        };
        let index = side.first.get() as i64 - roll as i64;
        let mut source = Source {
            material,
            path: Path {
                transport: side.transport,
                clip: side.clip,
                anchor,
            },
        };
        let position = side.positions[0].get();
        if self.stage == Stage::Idle || !self.goes_on(anchor, index, position) {
            // A run on is of frames the vocoder has made: without them it is silent.
            if side.run_on || !self.aim(source.path, index) {
                return silence(out);
            }
        }
        self.anchor = anchor;
        if self.stage == Stage::Priming {
            self.late.add(Losses::lost(1));
            self.finish(&mut source);
        }
        self.aimed = false;
        // Each turn finishes a hop, but for the first few after a start.
        for _ in 0..self.render_turns {
            if self.high >= index + len as i64 {
                break;
            }
            self.frame(&mut source);
        }
        let stride = self.capacity;
        for c in 0..width {
            let ring = &self.raw[c * stride..(c + 1) * stride];
            for (k, sample) in out[c * len..(c + 1) * len].iter_mut().enumerate() {
                let at = index + k as i64;
                *sample = if (self.low..self.high).contains(&at) {
                    ring[at.rem_euclid(stride as i64) as usize]
                } else {
                    F::ZERO
                };
            }
        }
    }

    fn advance(&mut self, material: &mut M, block: Block<'_, F, M::Audio>) -> bool {
        let Some(clip) = block.clip else {
            self.stage = Stage::Idle;
            return true;
        };
        if block.published {
            self.aimed = false;
            self.check_ahead(block.transport, clip);
        }
        if !block.free {
            return self.stage == Stage::Primed;
        }
        if !self.aimed {
            self.aimed = true;
            let composed = block.from + block.frames + Samples::new(AHEAD);
            let target = Self::target(block.transport, clip, composed);
            let kept = target.is_some_and(|(anchor, index)| {
                // A priming made standing is that of the roll that comes: nothing of it was heard.
                let same_count = anchor == self.anchor
                    || matches!(
                        (self.anchor, anchor),
                        (Anchor::Standing(_), Anchor::Rolled(_))
                    );
                self.stage != Stage::Idle
                    && same_count
                    && index == self.first
                    && detects(clip) == self.transients
                    && {
                        let path = Path {
                            transport: block.transport,
                            clip,
                            anchor,
                        };
                        let (position, _) = self.probe(path, index);
                        (position - self.first_position as f64 / COUNTS).abs() < 1.0
                    }
            });
            if let Some((anchor, _)) = target.filter(|_| kept) {
                self.anchor = anchor;
            }
            if !kept {
                self.stage = Stage::Idle;
                if let Some((anchor, index)) = target {
                    let path = Path {
                        transport: block.transport,
                        clip,
                        anchor,
                    };
                    self.aim(path, index);
                }
            }
        }
        let rate = self.line.step.abs();
        // A paced priming waits for its pages; one that is due goes on without them.
        if self.stage == Stage::Priming && material.has(clip, self.first_position, rate) {
            let anchor = self.anchor;
            let mut source = Source {
                material,
                path: Path {
                    transport: block.transport,
                    clip,
                    anchor,
                },
            };
            for _ in 0..self.edges(block.from, block.frames) {
                self.step(&mut source);
            }
        }
        self.stage != Stage::Priming
    }

    fn clear(&mut self) {
        self.stage = Stage::Idle;
        self.aimed = false;
    }
}

impl<F: Float + FftFloat> Vocoded<F> {
    /// Forgets the transients ahead where a change moved the path they were given for, though not
    /// what is read now: the detector looks again.
    fn check_ahead<A>(&mut self, transport: &Transport, clip: &Prepared<F, A>) {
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
