//! The audio side: places the clip, reads it, and joins the two sides of every jump.

use crate::check::{PreparedConfig, PublishedConfig};
use crate::material::{Drain, Material, drain_then_borrow};
use crate::place::{State, next_sound, place};
use crate::value::ClipMap;
use tutti_buffers::{ChannelCount, Float, Planes, PlanesMut};
use tutti_dsp_sample::{PlaybackPosition, SampleReader};
use tutti_dsp_splice::{Entry, Splice};
use tutti_graph_node::{AudioOutput, Io, Processor};
use tutti_nodes_control::{Published, SyncedTransport};
use tutti_rt_metrics::{CounterWriter, GaugeWriter};
use tutti_timeline::{Locates, Transport};
use tutti_units::{Frame, Samples};

/// The frames composed ahead of what is emitted, and the most composed in one piece: the old side
/// of a jump the node did not see coming is these frames.
pub(crate) const AHEAD: usize = crate::CLIP_FADE.get();

/// What the frames of a clip's sides are made of: the source read along the clip's path
/// ([`Direct`]), or a vocoder over it.
pub(crate) trait Engine<F: Float, M: Material<F>>: Send + 'static {
    /// Whether `next`, the output frame `at` after `prior`, is another side.
    fn jumps(&self, prior: &State, next: &State, map: Option<&ClipMap>, at: Frame) -> bool;

    /// Whether the frames composed ahead are of one signal with those that follow only while
    /// both are of the same output frames of the same roll: a signal made over time, as a
    /// vocoder's is, where a source read at a position is not.
    const BOUND_TO_A_ROLL: bool;

    /// The next frame to emit, at the output frame `from`, was composed as `then` and is `now`
    /// under `transport`.
    fn changed(
        &mut self,
        _transport: &Transport,
        _clip: Option<&PreparedConfig<F, M::Audio>>,
        _from: Frame,
        _then: &State,
        _now: &State,
    ) {
    }

    /// The frames from the output frame `from` on that were composed are not kept, and are composed
    /// again.
    fn composes_again(&mut self, _from: Frame) {}

    /// The output frames of a sounding clip no longer go on from those composed: a seek of a
    /// rolling transport, or a change of the graph's latency.
    fn broken(&mut self) {}

    /// The audio, its layout or its reading is not what it was.
    fn replaced(&mut self) {}

    /// The clip's start or time map is not what it was.
    fn relaid(&mut self) {}

    /// Writes to `out` the frames of a side: `positions.len() - 1` of them, the first at the
    /// output frame `side.first`.
    fn render(
        &mut self,
        material: &mut M,
        side: Side<'_, F, M::Audio>,
        out: &mut [F],
        missing: &mut [bool],
    );

    /// Gets ready for what is to sound, after the block of `block.frames` frames at
    /// `block.from`. Whether it is ready.
    fn advance(&mut self, _material: &mut M, _block: Block<'_, F, M::Audio>) -> bool {
        true
    }

    /// Forgets everything, as before the first block.
    fn clear(&mut self) {}
}

/// Which roll of a transport an output frame is of. Its output frames count from the frame it
/// started to play on, which a seek of it leaves where it is, so the seeks are told apart by
/// their count. Two blocks are of one signal only if both are equal: whatever asks that asks it
/// here.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Roll {
    /// The frame it started to play on.
    pub(crate) since: Frame,
    seeks: Locates,
}

impl Roll {
    /// None where `transport` is stopped.
    pub(crate) fn of(transport: &Transport) -> Option<Self> {
        transport.roll_frame().map(|since| Self {
            since,
            seeks: transport.locates(),
        })
    }
}

/// A side of the splice to render.
#[cfg_attr(
    not(feature = "fft"),
    expect(dead_code, reason = "only a vocoder asks where in time a side is")
)]
pub(crate) struct Side<'a, F: Float, A> {
    pub(crate) transport: &'a Transport,
    /// The roll its frames are of: for the old side of a jump, the one before it.
    pub(crate) roll: Option<Roll>,
    pub(crate) clip: &'a PreparedConfig<F, A>,
    /// Whether it is the old side of a jump, run on past the clip's window and region.
    pub(crate) run_on: bool,
    /// Whether the voice crossfades onto it from its first frame on. Where it does not, its frames
    /// go on from those rendered before with no step.
    pub(crate) spliced: bool,
    /// The output frame of its first frame.
    pub(crate) first: Frame,
    /// The path's position at each frame, and one past them.
    pub(crate) positions: &'a [PlaybackPosition],
}

/// What [`Engine::advance`] is told of the block just composed.
#[cfg_attr(
    not(feature = "fft"),
    expect(dead_code, reason = "only a vocoder gets ready for what comes")
)]
pub(crate) struct Block<'a, F: Float, A> {
    pub(crate) transport: &'a Transport,
    pub(crate) clip: Option<&'a PreparedConfig<F, A>>,
    pub(crate) from: Frame,
    pub(crate) frames: Samples,
    /// Whether the frames composed are done with what was rendered for them: silent, with no old
    /// side fading.
    pub(crate) free: bool,
    /// Whether a transport or a value was published.
    pub(crate) published: bool,
}

/// The source itself, read by the clip's interpolation: speed and pitch move together.
pub(crate) struct Direct;

impl<F: Float, M: Material<F>> Engine<F, M> for Direct {
    const BOUND_TO_A_ROLL: bool = false;

    fn jumps(&self, prior: &State, next: &State, map: Option<&ClipMap>, _at: Frame) -> bool {
        prior.jumps_to(next, map)
    }

    fn render(
        &mut self,
        material: &mut M,
        side: Side<'_, F, M::Audio>,
        out: &mut [F],
        missing: &mut [bool],
    ) {
        let reader = if side.run_on {
            &side.clip.reader_to_file_end
        } else {
            &side.clip.reader
        };
        let frames = side.positions.len() - 1;
        let channels = ChannelCount::clamped(out.len() / AHEAD);
        read(
            material,
            side.clip,
            reader,
            side.positions,
            channels,
            &mut out[..channels.count() * frames],
            missing,
        );
    }
}

/// Where the old side of a jump is read from.
#[derive(Clone, Copy)]
enum Old {
    Ahead,
    Path,
}

/// The frames composed ahead, the splice they went through, and the buffers of a piece.
///
/// Every buffer of samples is planar: one channel's frames after another's, at the stride of the
/// frames it is used at.
pub(crate) struct Voice<F: Float> {
    channels: ChannelCount,
    splice: Splice<F>,
    /// The next `ready_len` frames to emit, at a stride of [`AHEAD`].
    ready: Box<[F]>,
    ready_states: [State; AHEAD],
    ready_len: usize,
    /// What the next frame to emit was composed for: the roll of its transport, and its output
    /// frame.
    composed_for: (Option<Roll>, Frame),
    /// The roll of the last frame ahead.
    composed_to: Option<Roll>,
    /// The last frame composed.
    prior: State,
    /// Whether the next frame composed was joined already.
    joined: bool,
    /// The frames from the next one to compose that a tail reaches.
    tail: usize,
    /// The frames composed last that are exact silence.
    quiet: usize,
    segment: usize,
    /// One state past a piece: where its path goes.
    states: [State; AHEAD + 1],
    positions: [PlaybackPosition; AHEAD + 1],
    missing: [bool; AHEAD],
    /// A stretch of the side being composed, and what the splice made of it.
    side: Box<[F]>,
    spliced: Box<[F]>,
    /// The piece composed.
    piece: Box<[F]>,
}

/// Reads `positions.len() - 1` frames of `clip` through `reader` into `out`.
fn read<F: Float, M: Material<F>>(
    material: &mut M,
    clip: &PreparedConfig<F, M::Audio>,
    reader: &SampleReader,
    positions: &[PlaybackPosition],
    channels: ChannelCount,
    out: &mut [F],
    missing: &mut [bool],
) {
    let frames = positions.len() - 1;
    let interpolation = clip.interpolation();
    let out = &mut out[..channels.count() * frames];
    let done = PlanesMut::new(out, channels).is_ok_and(|mut planes| {
        material.read_along(
            &clip.audio,
            reader,
            interpolation,
            positions,
            &mut planes,
            &mut missing[..frames],
        )
    });
    // `set` checks the audio against the layout and the port, so no read is refused.
    if !done {
        out.fill(F::ZERO);
    }
}

impl<F: Float> Voice<F> {
    pub(crate) fn new(channels: ChannelCount) -> Self {
        let buffer = || vec![F::ZERO; channels.count() * AHEAD].into_boxed_slice();
        Self {
            channels,
            splice: Splice::new(channels),
            ready: buffer(),
            ready_states: [State::default(); AHEAD],
            ready_len: 0,
            composed_for: (None, Frame::ZERO),
            composed_to: None,
            prior: State::default(),
            joined: false,
            tail: 0,
            quiet: 0,
            segment: 0,
            states: [State::default(); AHEAD + 1],
            positions: [PlaybackPosition::default(); AHEAD + 1],
            missing: [false; AHEAD],
            side: buffer(),
            spliced: buffer(),
            piece: buffer(),
        }
    }

    /// Forgets what is ahead, as before the first block.
    fn clear(&mut self) {
        self.splice.clear();
        self.ready_len = 0;
        self.prior = State::default();
        self.joined = false;
        self.tail = 0;
        self.quiet = 0;
    }

    /// Whether a frame composed ahead waits for its pages.
    fn starved(&self) -> bool {
        self.ready_states[..self.ready_len].iter().any(|s| s.absent)
    }

    /// Compares the frames ahead with what `transport` and `clip` give them now. Where they
    /// differ, or `replaced` says the audio or its reading did, the frames ahead become the old
    /// side of a jump and are composed again.
    fn check<M: Material<F>, E: Engine<F, M>>(
        &mut self,
        material: &mut M,
        engine: &mut E,
        transport: &Transport,
        clip: Option<&PreparedConfig<F, M::Audio>>,
        from: Frame,
        replaced: bool,
    ) {
        let len = self.ready_len;
        if len == 0 {
            return;
        }
        place(
            transport,
            clip,
            from,
            &mut self.states[..len],
            &mut self.segment,
        );
        if let Some(clip) = clip {
            material.mark(clip, &mut self.states[..len]);
        }
        engine.changed(
            transport,
            clip,
            from,
            &self.ready_states[0],
            &self.states[0],
        );
        let elsewhere =
            E::BOUND_TO_A_ROLL && self.composed_for != (Roll::of(transport.at(from)), from);
        // A seek onto the place playback is on moves nothing, and is of another roll.
        let last = Frame::new(from.get() + len as u64 - 1);
        let reseeks = E::BOUND_TO_A_ROLL && self.composed_to != Roll::of(transport.at(last));
        let broken = replaced || elsewhere || reseeks;
        let same = !broken
            && self.states[..len]
                .iter()
                .zip(&self.ready_states[..len])
                .all(|(now, then)| now.sounds_as(then));
        if same {
            // What was composed is kept, and so is what it counts as. A frame that wants no
            // pages now is not missing any: one composed past a queued seek, where the clip
            // would have sounded, is silent like the frame the seek puts there.
            for (now, then) in self.states[..len].iter_mut().zip(&self.ready_states) {
                now.missed = then.missed && now.absent;
            }
            self.ready_states[..len].copy_from_slice(&self.states[..len]);
            self.prior = self.states[len - 1];
            return;
        }
        engine.composes_again(from);
        if elsewhere && self.ready_states[0].sounds {
            engine.broken();
        }
        // Frames not composed are silence.
        for c in 0..self.channels.count() {
            self.ready[c * AHEAD + len..(c + 1) * AHEAD].fill(F::ZERO);
        }
        let silent = self.ready.iter().all(|sample| *sample == F::ZERO);
        let new = self.states[0];
        // A change that leaves the place read, such as of the gain, starts no new side.
        let starts = !self.ready_states[0].reads_as(&new) && new.starts_the_sample();
        self.splice.clear();
        self.tail = 0;
        if new.sounds || !silent {
            self.join(Old::Ahead, starts);
        }
        self.joined = true;
        self.ready_len = 0;
    }

    /// Hands an old side to the splice: the frames ahead for a jump found after they were
    /// composed, or the path just run on in `side`. `starts` says that the new side starts on
    /// its material's first frame, where it enters at full.
    fn join(&mut self, old: Old, starts: bool) {
        let entry = if starts { Entry::Full } else { Entry::Faded };
        let old = match old {
            Old::Ahead => &self.ready,
            Old::Path => &self.side,
        };
        // The buffer is of the splice's width and of its length, which it refuses nothing of.
        if let Ok(old) = Planes::new(old, self.channels) {
            let _ = self.splice.jump(old, entry);
        }
        self.tail = AHEAD;
    }

    /// Composes `frames` frames from `from`, at most [`AHEAD`], into `self.piece`, their states
    /// into `self.states`.
    fn compose<M: Material<F>, E: Engine<F, M>>(
        &mut self,
        material: &mut M,
        engine: &mut E,
        transport: &Transport,
        clip: Option<&PreparedConfig<F, M::Audio>>,
        from: Frame,
        frames: usize,
    ) {
        place(
            transport,
            clip,
            from,
            &mut self.states[..=frames],
            &mut self.segment,
        );
        if let Some(clip) = clip {
            material.mark(clip, &mut self.states[..=frames]);
        }
        let map = clip.and_then(|clip| clip.map.as_ref());
        let mut done = 0;
        let mut spliced = self.joined;
        for at in 0..frames {
            let state = self.states[at];
            let joined = std::mem::take(&mut self.joined);
            if !joined && engine.jumps(&self.prior, &state, map, from + Samples::new(at)) {
                self.stretch(
                    material,
                    engine,
                    transport,
                    clip,
                    from,
                    done..at,
                    frames,
                    (spliced, true),
                );
                (done, spliced) = (at, true);
                self.run_on(material, engine, transport, clip, from + Samples::new(at));
                self.join(Old::Path, state.starts_the_sample());
            }
            self.prior = state;
            if state.sounds || self.tail > 0 {
                self.quiet = 0;
            } else {
                self.quiet = self.quiet.saturating_add(1);
            }
            self.states[at].missed = state.absent && self.tail == 0;
            self.tail = self.tail.saturating_sub(1);
        }
        let (last, next) = (&self.states[frames - 1], &self.states[frames]);
        let jumps = engine.jumps(last, next, map, from + Samples::new(frames));
        self.stretch(
            material,
            engine,
            transport,
            clip,
            from,
            done..frames,
            frames,
            (spliced, jumps),
        );
    }

    /// Renders the frames `span` of a piece of `frames` frames, which have one side, and passes
    /// them through the splice. `spliced` says that the splice takes them as a new side, and `ends`
    /// that the side does not go on to the state after.
    #[expect(
        clippy::too_many_arguments,
        reason = "the material, the engine and what they render are borrowed apart"
    )]
    fn stretch<M: Material<F>, E: Engine<F, M>>(
        &mut self,
        material: &mut M,
        engine: &mut E,
        transport: &Transport,
        clip: Option<&PreparedConfig<F, M::Audio>>,
        from: Frame,
        span: std::ops::Range<usize>,
        frames: usize,
        (spliced, ends): (bool, bool),
    ) {
        let len = span.len();
        if len == 0 {
            return;
        }
        let (channels, width) = (self.channels, self.channels.count());
        let last = self.states[span.end - 1];
        match clip.filter(|_| last.sounds) {
            Some(clip) => {
                for (position, state) in self.positions.iter_mut().zip(&self.states[span.clone()]) {
                    *position = PlaybackPosition::new(state.position);
                }
                let goes = if ends {
                    last.run_on(1)
                } else {
                    self.states[span.end].position
                };
                self.positions[len] = PlaybackPosition::new(goes);
                let first = from + Samples::new(span.start);
                let side = Side {
                    transport,
                    roll: Roll::of(transport.at(first)),
                    clip,
                    run_on: false,
                    spliced,
                    first,
                    positions: &self.positions[..=len],
                };
                engine.render(material, side, &mut self.side, &mut self.missing);
                let states = &self.states[span.clone()];
                for plane in self.side.chunks_exact_mut(len).take(width) {
                    for (sample, state) in plane.iter_mut().zip(states) {
                        *sample *= F::from_design(state.level);
                    }
                }
            }
            None => self.side[..width * len].fill(F::ZERO),
        }
        let side = Planes::new(&self.side[..width * len], channels);
        let out = PlanesMut::new(&mut self.spliced[..width * len], channels);
        // Both are of the splice's width and of one length, which it refuses nothing of.
        if let (Ok(side), Ok(mut out)) = (side, out) {
            let _ = self.splice.compose(side, &mut out);
        }
        for c in 0..width {
            self.piece[c * frames + span.start..c * frames + span.end]
                .copy_from_slice(&self.spliced[c * len..(c + 1) * len]);
        }
    }

    /// Writes to `self.side` the path of the last frame composed run on for [`AHEAD`] frames: past
    /// the clip's window and its region's end, and silence where it did not sound.
    /// `from` is the frame it runs on from: the one after the last composed.
    fn run_on<M: Material<F>, E: Engine<F, M>>(
        &mut self,
        material: &mut M,
        engine: &mut E,
        transport: &Transport,
        clip: Option<&PreparedConfig<F, M::Audio>>,
        from: Frame,
    ) {
        let prior = self.prior;
        let Some(clip) = clip.filter(|_| prior.sounds) else {
            self.side.fill(F::ZERO);
            return;
        };
        for (k, position) in self.positions.iter_mut().enumerate() {
            *position = PlaybackPosition::new(prior.run_on(k + 1));
        }
        let last = Frame::new(from.get().saturating_sub(1));
        let side = Side {
            transport,
            roll: Roll::of(transport.at(last)),
            clip,
            run_on: true,
            spliced: false,
            first: from,
            positions: &self.positions,
        };
        engine.render(material, side, &mut self.side, &mut self.missing);
        // The level goes on by the place in the window too.
        for plane in self.side.as_chunks_mut::<AHEAD>().0 {
            for (k, sample) in plane.iter_mut().enumerate() {
                let on = k as i64 + 1;
                let level = clip.level.at(
                    prior.since.saturating_add(on),
                    prior.until.saturating_sub(on),
                );
                *sample *= F::from_design(level);
            }
        }
    }

    /// Writes the next block to `out` and composes the frames after it. Returns the frames of the
    /// block left silent because their segment was refused, and those because pages were not in.
    fn block<M: Material<F>, E: Engine<F, M>>(
        &mut self,
        material: &mut M,
        engine: &mut E,
        transport: &Transport,
        clip: Option<&PreparedConfig<F, M::Audio>>,
        from: Frame,
        out: &mut PlanesMut<'_, F>,
    ) -> Silenced {
        let frames = out.frames().get();
        let width = self.channels.count();
        let from = from.get();
        let taken = frames.min(self.ready_len);
        let mut silenced = Silenced::default();
        silenced.count(&self.ready_states[..taken]);
        for c in 0..width {
            out.plane_mut(c)[..taken].copy_from_slice(&self.ready[c * AHEAD..][..taken]);
            self.ready
                .copy_within(c * AHEAD + taken..c * AHEAD + self.ready_len, c * AHEAD);
        }
        self.ready_states.copy_within(taken..self.ready_len, 0);
        self.ready_len -= taken;
        let mut done = taken;
        while done < frames {
            let len = AHEAD.min(frames - done);
            self.compose(
                material,
                engine,
                transport,
                clip,
                Frame::new(from + done as u64),
                len,
            );
            for c in 0..width {
                out.plane_mut(c)[done..done + len].copy_from_slice(&self.piece[c * len..][..len]);
            }
            silenced.count(&self.states[..len]);
            done += len;
        }
        let next = Frame::new(from + frames as u64);
        self.composed_for = (Roll::of(transport.at(next)), next);
        let len = AHEAD - self.ready_len;
        if len > 0 {
            let at = from + frames as u64 + self.ready_len as u64;
            self.compose(material, engine, transport, clip, Frame::new(at), len);
            for c in 0..width {
                self.ready[c * AHEAD + self.ready_len..(c + 1) * AHEAD]
                    .copy_from_slice(&self.piece[c * len..][..len]);
            }
            self.ready_states[self.ready_len..].copy_from_slice(&self.states[..len]);
            self.ready_len = AHEAD;
        }
        let last = Frame::new(next.get() + AHEAD as u64 - 1);
        self.composed_to = Roll::of(transport.at(last));
        silenced
    }
}

/// The frames of a block left silent for a cause the node counts.
#[derive(Clone, Copy, Debug, Default)]
struct Silenced {
    refused: usize,
    missed: usize,
}

impl Silenced {
    /// Adds those of `states`, the states of frames emitted.
    fn count(&mut self, states: &[State]) {
        self.refused += states.iter().filter(|s| s.refused).count();
        self.missed += states.iter().filter(|s| s.missed).count();
    }
}

/// What wakes a node that reported idle, beside something new to read.
#[derive(Clone, Copy)]
pub(crate) struct Sleep {
    /// The output frame of the call that reported. A committed latency change that moves the
    /// output frame back over it wakes the node, which may sound there.
    pub(crate) since: Frame,
    /// The first output frame a block must be short of for the node to stay asleep: what the
    /// clip may next sound at, less the material's lead. `None` where nothing comes.
    pub(crate) until: Option<Frame>,
}

impl Sleep {
    /// Woken by something new to read alone, as a stopped transport's clip is.
    pub(crate) const UNTIL_NEWS: Self = Self {
        since: Frame::ZERO,
        until: None,
    };

    fn is_over(self, output_frame: Frame, block_frames: Samples) -> bool {
        let end = output_frame.get().saturating_add(block_frames.get() as u64);
        output_frame < self.since || self.until.is_some_and(|until| until.get() < end)
    }

    /// How long a node may sleep under `transport` after a block of `frames` frames at `from` with
    /// silence composed ahead of it: `None` where the clip is, or is about to be, where it may
    /// sound.
    fn after<F: Float, A>(
        transport: &Transport,
        clip: Option<&PreparedConfig<F, A>>,
        lead: u64,
        from: Frame,
        frames: Samples,
    ) -> Option<Self> {
        let next = from + frames;
        let now = transport.at(next);
        if now.roll_frame().is_none() && now.next_change().is_none() {
            return Some(Self::UNTIL_NEWS);
        }
        // The frames before this one are composed, and silent.
        let composed = next + Samples::new(AHEAD);
        let until = match clip.and_then(|clip| next_sound(transport, clip, composed)) {
            Some((sounds, _)) => {
                // One already past was got ready for, or will not be.
                let until = Frame::new(sounds.get().saturating_sub(lead));
                (until >= next).then_some(Some(until))?
            }
            None => None,
        };
        Some(Self { since: from, until })
    }
}

/// The transport a clip at `frame` gets ready for: the one in force there while it rolls, and while
/// it is stopped the one that starts next. Where none does, that is the last one queued: a later
/// play starts from its place.
pub(crate) fn prepares_for(transport: &Transport, frame: Frame) -> &Transport {
    let end = Frame::new(u64::MAX);
    let mut rolls = transport.spans(frame..end).map(|(_, now)| now);
    rolls
        .find(|now| now.roll_frame().is_some())
        .unwrap_or_else(|| transport.at(end))
}

/// The processor of a [`Clip`](crate::Clip).
pub(crate) struct ClipProcessor<F: Float, M: Material<F>, E: Engine<F, M> = Direct> {
    pub(crate) values: Published<PublishedConfig<F, M::Audio>>,
    pub(crate) transport: SyncedTransport,
    pub(crate) node: Playing<F, M, E>,
}

/// What plays the value along the transport.
pub(crate) struct Playing<F: Float, M: Material<F>, E: Engine<F, M>> {
    pub(crate) engine: E,
    pub(crate) output: AudioOutput,
    pub(crate) material: M,
    /// The `content` of the value composed from last.
    pub(crate) content: u64,
    /// The `place` of that value.
    pub(crate) place: u64,
    pub(crate) voice: Voice<F>,
    pub(crate) out_of_range: CounterWriter<Samples>,
    pub(crate) other_rate: CounterWriter<Samples>,
    /// One past the locate count prepared for, or 0.
    pub(crate) prepared: GaugeWriter<u64>,
    /// What the last report of idle wakes for.
    pub(crate) sleep: Sleep,
}

impl<F: Float, M: Material<F>, E: Engine<F, M>> Drain for Playing<F, M, E> {
    fn drain(&mut self) {
        self.material.drain();
    }
}

impl<F: Float, M: Material<F>, E: Engine<F, M>> Playing<F, M, E> {
    /// A block under `transport`, `None` for one at another rate than the graph's. `moved` says
    /// that the transport is another than in the block before, and `set` that the value is.
    fn process(
        &mut self,
        io: &mut Io<'_, '_, F>,
        value: &PublishedConfig<F, M::Audio>,
        transport: Option<&Transport>,
        (moved, set): (bool, bool),
    ) {
        let from = io.output_frame();
        let follows = io.output_follows_on();
        let frames = io.block_frames();
        let next = from + frames;
        let mut out = io.audio_output(self.output);
        let Some(transport) = transport else {
            for c in 0..out.channels().count() {
                out.plane_mut(c).fill(F::ZERO);
            }
            self.other_rate.add(frames);
            self.voice.clear();
            self.engine.clear();
            self.prepared.set(0);
            self.sleep = Sleep::UNTIL_NEWS;
            io.report_idle();
            return;
        };
        let published = moved || set;
        let stopped = transport.at(next).roll_frame().is_none();
        let clip = value.clip.as_ref();
        let replaced = value.audio_version != self.content;
        self.content = value.audio_version;
        if replaced {
            self.engine.replaced();
        }
        if value.placement_version != self.place {
            self.place = value.placement_version;
            self.engine.relaid();
        }
        if published || !follows || self.voice.starved() {
            self.voice.check(
                &mut self.material,
                &mut self.engine,
                transport,
                clip,
                from,
                replaced,
            );
        }
        let silenced = self.voice.block(
            &mut self.material,
            &mut self.engine,
            transport,
            clip,
            from,
            &mut out,
        );
        if silenced.refused > 0 {
            self.out_of_range.add(Samples::new(silenced.refused));
        }
        if silenced.missed > 0 {
            self.material.missed(silenced.missed);
        }
        // The count goes out before the generation that a reader of readiness looks at first.
        let starved = self.voice.starved();
        let primed = self.engine.advance(
            &mut self.material,
            Block {
                transport,
                clip,
                from,
                frames,
                free: self.voice.quiet >= AHEAD,
                published,
            },
        );
        let ready = primed
            && (clip.is_none()
                || self
                    .material
                    .ready(transport, value.config_version, stopped, starved));
        let count = prepares_for(transport, next).locates().get();
        self.prepared
            .set(if ready { count.wrapping_add(1) } else { 0 });
        self.material.emitted(next);
        // The frames ahead are silence, and a stopped transport gives no more sound; a rolling one
        // gives none before what `next_sound` says. A clip that is not prepared yet goes on
        // looking for its pages.
        if self.material.is_lost() && self.voice.quiet >= AHEAD {
            // A failed clip with nothing loaded costs nothing until a retry sends it pages, or
            // a new transport or config is heard of.
            self.sleep = Sleep::UNTIL_NEWS;
            self.voice.clear();
            io.report_idle();
        } else if ready && self.voice.quiet >= AHEAD {
            let lead = self.material.lead();
            let sleep = Sleep::after(transport, clip, lead, from, frames);
            if let Some(sleep) = sleep {
                self.sleep = sleep;
                self.voice.clear();
                io.report_idle();
            }
        }
    }
}

impl<F: Float, M: Material<F>, E: Engine<F, M>> Processor<F> for ClipProcessor<F, M, E> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let from = io.output_frame();
        let block = from..from + io.block_frames();
        let Self {
            values,
            transport,
            node,
        } = self;
        node.material.load(from);
        drain_then_borrow(node, |node| {
            values.read_new(from, |value, set| {
                transport.read_new(block, |transport, moved| {
                    node.process(io, value, transport, (moved, set));
                });
            });
        });
    }

    fn end(&mut self, io: &mut Io<'_, '_, F>) {
        let mut out = io.audio_output(self.node.output);
        let voice = &self.node.voice;
        let frames = out.frames().get();
        let faded = frames.min(voice.ready_len);
        for c in 0..out.channels().count() {
            let ready = &voice.ready[c * AHEAD..];
            let plane = out.plane_mut(c);
            for (k, sample) in plane.iter_mut().enumerate() {
                *sample = if k < faded {
                    let gain = (faded - k) as f64 / faded as f64;
                    F::from_design(gain) * ready[k]
                } else {
                    F::ZERO
                };
            }
        }
    }

    fn wakes(&mut self, output_frame: Frame, block_frames: Samples) -> bool {
        self.node.sleep.is_over(output_frame, block_frames)
            || self.transport.wakes(output_frame, block_frames)
            || self.values.written()
            || self.node.material.arrived()
    }
}
