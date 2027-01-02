//! The audio side: places the clip, reads it, and joins the two sides of every jump.

use crate::check::{PreparedConfig, PublishedConfig};
use crate::controls::ReadinessRequest;
use crate::frame_source::{DrainArrivals, FrameSource, drain_then_borrow};
use crate::place::{FrameState, next_sounding_frame, states_along_transport};
use crate::value::ClipMap;
use core::ops::Range;
use tutti_buffers::{ChannelCount, Float, Planes, PlanesMut};
use tutti_dsp_sample::{PlaybackPosition, SampleReader};
use tutti_dsp_splice::{Entry, Splice};
use tutti_graph_controls::PublishedValueReader;
use tutti_graph_node::{AudioOutput, Io, Processor};
use tutti_graph_transport::SyncedTransport;
use tutti_rt_metrics::{CounterWriter, GaugeWriter};
use tutti_rt_seqlock::SeqLockWriter;
use tutti_timeline::{LocateId, Transport};
use tutti_units::{Frame, Samples};

/// The frames composed ahead of what is emitted, and the most composed in one piece: the old side
/// of a jump the node did not see coming is these frames.
pub(crate) const COMPOSE_AHEAD_FRAMES: usize = crate::CLIP_FADE.get();

/// What the frames of a clip's sides are made of: the source read along the clip's path
/// ([`DirectRenderer`]), or a vocoder over it.
pub(crate) trait ClipRenderer<F: Float, M: FrameSource<F>>: Send + 'static {
    /// Whether `next`, the output frame `at` after `prior`, is another side.
    fn is_new_side(
        &self,
        prior: &FrameState,
        next: &FrameState,
        map: Option<&ClipMap>,
        at: Frame,
    ) -> bool;

    /// Whether the frames composed ahead are of one signal with those that follow only while
    /// both are of the same output frames of the same roll: a signal made over time, as a
    /// vocoder's is, where a source read at a position is not.
    const TIED_TO_TRANSPORT_ROLL: bool;

    /// The next frame to emit, at the output frame `from`, was composed as `then` and is `now`
    /// under `transport`.
    fn next_state_changed(
        &mut self,
        _transport: &Transport,
        _clip: Option<&PreparedConfig<F, M::Audio>>,
        _from: Frame,
        _then: &FrameState,
        _now: &FrameState,
    ) {
    }

    /// The frames from the output frame `from` on that were composed are not kept, and are composed
    /// again.
    fn discard_composed_from(&mut self, _from: Frame) {}

    /// The output frames of a sounding clip no longer go on from those composed: a seek of a
    /// rolling transport, or a change of the graph's latency.
    fn on_discontinuity(&mut self) {}

    /// The audio, its layout or its reading is not what it was.
    fn on_audio_replaced(&mut self) {}

    /// The clip's start or time map is not what it was.
    fn on_placement_changed(&mut self) {}

    /// Writes to `out` the frames of a side: `positions.len() - 1` of them, the first at the
    /// output frame `side.first`.
    fn render(
        &mut self,
        frame_source: &mut M,
        side: SpliceSide<'_, F, M::Audio>,
        out: &mut [F],
        missing: &mut [bool],
    );

    /// The frames from `from` to where [`prepare_ahead`](Self::prepare_ahead) next decides
    /// anything: a piece ends there.
    fn frames_to_grid_edge(&self, _from: Frame) -> usize {
        COMPOSE_AHEAD_FRAMES
    }

    /// Gets ready for what is to sound, after the block of `block.frames` frames at
    /// `block.from`. Whether it is ready.
    fn prepare_ahead(&mut self, _material: &mut M, _block: ComposedBlock<'_, F, M::Audio>) -> bool {
        true
    }

    /// Forgets everything, as before the first block.
    fn clear(&mut self) {}
}

/// Which roll of a transport an output frame is of. Its output frames count from the frame it
/// started to play on, which a seek of it leaves where it is, so the seeks are told apart by
/// their ids. Two blocks are of one signal only if both are equal: whatever asks that asks it
/// here.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct TransportRoll {
    /// The frame it started to play on.
    pub(crate) since: Frame,
    locate_id: LocateId,
}

impl TransportRoll {
    /// None where `transport` is stopped.
    pub(crate) fn of(transport: &Transport) -> Option<Self> {
        transport.roll_frame().map(|since| Self {
            since,
            locate_id: transport.locate_id(),
        })
    }
}

/// A side of the splice to render.
#[cfg_attr(
    not(feature = "fft"),
    expect(dead_code, reason = "only a vocoder asks where in time a side is")
)]
pub(crate) struct SpliceSide<'a, F: Float, A> {
    pub(crate) transport: &'a Transport,
    /// The roll its frames are of: for the old side of a jump, the one before it.
    pub(crate) roll: Option<TransportRoll>,
    pub(crate) clip: &'a PreparedConfig<F, A>,
    /// Whether it is the old side of a jump, run on past the clip's window and region.
    pub(crate) is_old_side: bool,
    /// Whether the splice crossfades onto it from its first frame on. Where it does not, its frames
    /// go on from those rendered before with no step.
    pub(crate) is_crossfaded: bool,
    /// The output frame of its first frame.
    pub(crate) first_frame: Frame,
    /// The path's position at each frame, and one past them.
    pub(crate) positions: &'a [PlaybackPosition],
}

/// What [`ClipRenderer::prepare_ahead`] is told of the block just composed.
#[cfg_attr(
    not(feature = "fft"),
    expect(dead_code, reason = "only a vocoder gets ready for what comes")
)]
pub(crate) struct ComposedBlock<'a, F: Float, A> {
    pub(crate) transport: &'a Transport,
    pub(crate) clip: Option<&'a PreparedConfig<F, A>>,
    pub(crate) from: Frame,
    pub(crate) frames: Samples,
    /// Whether the frames composed are done with what was rendered for them: silent, with no old
    /// side fading.
    pub(crate) is_silent_ahead: bool,
    /// Whether a transport or a value was published.
    pub(crate) has_new_publication: bool,
}

/// The source itself, read by the clip's interpolation: speed and pitch move together.
pub(crate) struct DirectRenderer;

impl<F: Float, M: FrameSource<F>> ClipRenderer<F, M> for DirectRenderer {
    const TIED_TO_TRANSPORT_ROLL: bool = false;

    fn is_new_side(
        &self,
        prior: &FrameState,
        next: &FrameState,
        map: Option<&ClipMap>,
        _at: Frame,
    ) -> bool {
        prior.is_jump_to(next, map)
    }

    fn render(
        &mut self,
        frame_source: &mut M,
        side: SpliceSide<'_, F, M::Audio>,
        out: &mut [F],
        missing: &mut [bool],
    ) {
        let reader = if side.is_old_side {
            &side.clip.reader_to_file_end
        } else {
            &side.clip.reader
        };
        let frames = side.positions.len() - 1;
        let channels = ChannelCount::clamped(out.len() / COMPOSE_AHEAD_FRAMES);
        read(
            frame_source,
            side.clip,
            reader,
            side.positions,
            channels,
            &mut out[..channels.count() * frames],
            missing,
        );
    }
}

/// The frames composed ahead, the splice they went through, and the buffers of a piece.
///
/// Every buffer of samples is planar: one channel's frames after another's, at the stride of the
/// frames it is used at.
pub(crate) struct SplicedOutput<F: Float> {
    channels: ChannelCount,
    splice: Splice<F>,
    /// The next `ahead_len` frames to emit, at a stride of [`COMPOSE_AHEAD_FRAMES`].
    ahead: Box<[F]>,
    ahead_states: [FrameState; COMPOSE_AHEAD_FRAMES],
    ahead_len: usize,
    /// What the next frame to emit was composed for: the roll of its transport, and its output
    /// frame.
    ahead_composed_for: (Option<TransportRoll>, Frame),
    /// The roll of the last frame ahead.
    ahead_last_roll: Option<TransportRoll>,
    /// The last frame composed.
    last_state: FrameState,
    /// Whether the next frame composed was joined already.
    is_next_joined: bool,
    /// The frames from the next one to compose that a tail reaches.
    tail_frames: usize,
    /// Whether the old side joined to the next frame composed lacked pages.
    is_next_lacking: bool,
    /// What a missing page can still change of the frames to be put out.
    reach: MissingReach,
    /// The state of the last frame put out.
    last_put_out: FrameState,
    /// The frames composed last that are exact silence.
    silent_frames: usize,
    segment_hint: usize,
    /// One state past a piece: where its path goes.
    states: [FrameState; COMPOSE_AHEAD_FRAMES + 1],
    positions: [PlaybackPosition; COMPOSE_AHEAD_FRAMES + 1],
    missing: [bool; COMPOSE_AHEAD_FRAMES],
    /// A stretch of the side being composed, and what the splice made of it.
    side_buffer: Box<[F]>,
    spliced_buffer: Box<[F]>,
    /// The piece composed.
    piece_buffer: Box<[F]>,
}

/// Reads `positions.len() - 1` frames of `clip` through `reader` into `out`.
fn read<F: Float, M: FrameSource<F>>(
    frame_source: &mut M,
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
        frame_source.read_along(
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

impl<F: Float> SplicedOutput<F> {
    pub(crate) fn new(channels: ChannelCount) -> Self {
        let buffer = || vec![F::ZERO; channels.count() * COMPOSE_AHEAD_FRAMES].into_boxed_slice();
        Self {
            channels,
            splice: Splice::new(channels),
            ahead: buffer(),
            ahead_states: [FrameState::default(); COMPOSE_AHEAD_FRAMES],
            ahead_len: 0,
            ahead_composed_for: (None, Frame::ZERO),
            ahead_last_roll: None,
            last_state: FrameState::default(),
            is_next_joined: false,
            tail_frames: 0,
            is_next_lacking: false,
            reach: MissingReach::default(),
            last_put_out: FrameState::default(),
            silent_frames: 0,
            segment_hint: 0,
            states: [FrameState::default(); COMPOSE_AHEAD_FRAMES + 1],
            positions: [PlaybackPosition::default(); COMPOSE_AHEAD_FRAMES + 1],
            missing: [false; COMPOSE_AHEAD_FRAMES],
            side_buffer: buffer(),
            spliced_buffer: buffer(),
            piece_buffer: buffer(),
        }
    }

    /// Forgets what is ahead, as before the first block.
    fn clear(&mut self) {
        self.splice.clear();
        self.ahead_len = 0;
        self.last_state = FrameState::default();
        self.is_next_joined = false;
        self.tail_frames = 0;
        self.is_next_lacking = false;
        self.reach = MissingReach::default();
        self.last_put_out = FrameState::default();
        self.silent_frames = 0;
    }

    /// Whether a frame composed ahead waits for its pages.
    fn waits_for_pages(&self) -> bool {
        self.ahead_states[..self.ahead_len]
            .iter()
            .any(|s| s.is_not_loaded)
    }

    /// Whether frames are still to be put out that a missing page can have changed.
    fn has_affected_ahead(&self) -> bool {
        self.reach.frames > 0
            || self.ahead_states[..self.ahead_len]
                .iter()
                .any(FrameState::lacks_pages)
    }

    /// Compares the frames ahead with what `transport` and `clip` give them now. Where they
    /// differ, or `replaced` says the audio or its reading did, the frames ahead become the old
    /// side of a jump and are composed again.
    fn recompose_if_changed<M: FrameSource<F>, E: ClipRenderer<F, M>>(
        &mut self,
        frame_source: &mut M,
        clip_renderer: &mut E,
        transport: &Transport,
        clip: Option<&PreparedConfig<F, M::Audio>>,
        from: Frame,
        replaced: bool,
    ) {
        let len = self.ahead_len;
        if len == 0 {
            return;
        }
        states_along_transport(
            transport,
            clip,
            from,
            &mut self.states[..len],
            &mut self.segment_hint,
        );
        if let Some(clip) = clip {
            frame_source.mark_states_not_loaded(clip, &mut self.states[..len]);
        }
        clip_renderer.next_state_changed(
            transport,
            clip,
            from,
            &self.ahead_states[0],
            &self.states[0],
        );
        let elsewhere = E::TIED_TO_TRANSPORT_ROLL
            && self.ahead_composed_for != (TransportRoll::of(transport.at(from)), from);
        // A seek onto the place playback is on moves nothing, and is of another roll.
        let last = Frame::new(from.get() + len as u64 - 1);
        let reseeks = E::TIED_TO_TRANSPORT_ROLL
            && self.ahead_last_roll != TransportRoll::of(transport.at(last));
        let broken = replaced || elsewhere || reseeks;
        if !broken && self.compose_from_arrived(frame_source, clip_renderer, transport, clip, from)
        {
            return;
        }
        // Judged as with every page in, so that a clip is composed anew where the loaded one
        // is, and besides only where a frame that lacked its pages can now be read.
        let same = !broken
            && self.states[..len]
                .iter()
                .zip(&self.ahead_states[..len])
                .all(|(now, then)| {
                    now.sounds_same_when_loaded_as(then) && !(then.is_not_loaded && now.sounds)
                });
        if same {
            // What was composed is kept, and so is what it lacked.
            for (now, then) in self.states[..len].iter_mut().zip(&self.ahead_states) {
                now.starts_splice = then.starts_splice;
                now.splice_lacks_pages = then.splice_lacks_pages;
                now.is_clear_of_tails = then.is_clear_of_tails;
                now.is_changed_by_missing_pages = then.is_changed_by_missing_pages;
                now.sounds = then.sounds;
            }
            self.last_state = self.states[len - 1];
            for (now, then) in self.states[..len].iter_mut().zip(&self.ahead_states) {
                // As unmarked as it was: see `compose`.
                now.is_not_loaded &= then.is_not_loaded;
            }
            self.ahead_states[..len].copy_from_slice(&self.states[..len]);
            return;
        }
        // Where only pages have come, the frames before the first that lacked one are as they
        // should be, and stay: the splice is from there.
        let kept = if !broken
            && self.states[..len]
                .iter()
                .zip(&self.ahead_states[..len])
                .all(|(now, then)| now.differs_by_pages_alone(then))
        {
            self.ahead_states[..len]
                .iter()
                .position(|then| then.is_not_loaded)
                .unwrap_or(0)
        } else {
            0
        };
        clip_renderer.discard_composed_from(from + Samples::new(kept));
        if elsewhere && self.ahead_states[0].sounds {
            clip_renderer.on_discontinuity();
        }
        // The old side: the frames ahead from there on. Frames not composed are silence.
        for c in 0..self.channels.count() {
            let plane = c * COMPOSE_AHEAD_FRAMES;
            self.side_buffer[plane..plane + len - kept]
                .copy_from_slice(&self.ahead[plane + kept..plane + len]);
            self.side_buffer[plane + len - kept..plane + COMPOSE_AHEAD_FRAMES].fill(F::ZERO);
        }
        let silent = self.side_buffer.iter().all(|sample| *sample == F::ZERO);
        let new = self.states[kept];
        let then = self.ahead_states[kept];
        // A change that leaves the place read, such as of the gain, starts no new side.
        let starts = !then.reads_same_position(&new) && new.is_at_sample_start();
        self.splice.clear();
        self.tail_frames = 0;
        let old = &self.ahead_states[..len];
        self.is_next_lacking = kept > 0 || old.iter().any(FrameState::lacks_pages);
        // An old side that is silent only for its pages is spliced as the loaded one is: the
        // fade it starts is what a jump met within it goes on from. At a gain of zero, and under
        // no tail, the loaded one is silent too.
        let lacks = kept > 0
            || old.iter().any(|state| {
                state.lacks_pages() && (state.gain != 0.0 || !state.is_clear_of_tails)
            });
        if new.sounds || !silent || lacks {
            self.splice_old_side(starts);
        }
        self.is_next_joined = true;
        self.ahead_len = kept;
    }

    /// Composes the frames ahead anew from the first one whose pages were not in, if they have
    /// come and nothing that lacked them has been put out: no fade is owed to them. Returns
    /// whether it has.
    fn compose_from_arrived<M: FrameSource<F>, E: ClipRenderer<F, M>>(
        &mut self,
        frame_source: &mut M,
        clip_renderer: &mut E,
        transport: &Transport,
        clip: Option<&PreparedConfig<F, M::Audio>>,
        from: Frame,
    ) -> bool {
        let len = self.ahead_len;
        let Some(start) = self.ahead_states[..len]
            .iter()
            .position(|then| then.is_not_loaded)
        else {
            return false;
        };
        let put_out = &self.last_put_out;
        // A tail reaching the frame from before it cannot be made again.
        if !self.ahead_states[start].is_clear_of_tails || start == 0 && put_out.is_not_loaded {
            return false;
        }
        let now = &self.states[..len];
        // Nothing but the pages may have changed.
        let is_kept = now[..start]
            .iter()
            .zip(&self.ahead_states)
            .all(|(now, then)| now.sounds_same_as(then));
        let is_arrived = !now[start].is_not_loaded
            && now[start..]
                .iter()
                .zip(&self.ahead_states[start..len])
                .all(|(now, then)| now.differs_by_pages_alone(then));
        if !is_kept || !is_arrived {
            return false;
        }
        let first = Frame::new(from.get() + start as u64);
        let prior = match start.checked_sub(1) {
            Some(before) => self.ahead_states[before],
            // It has been put out.
            None => self.last_put_out,
        };
        clip_renderer.discard_composed_from(first);
        self.splice.clear();
        self.tail_frames = 0;
        self.is_next_joined = false;
        self.is_next_lacking = false;
        self.last_state = prior;
        let frames = len - start;
        self.compose(frame_source, clip_renderer, transport, clip, first, frames);
        for c in 0..self.channels.count() {
            self.ahead[c * COMPOSE_AHEAD_FRAMES + start..c * COMPOSE_AHEAD_FRAMES + len]
                .copy_from_slice(&self.piece_buffer[c * frames..][..frames]);
        }
        self.ahead_states[start..len].copy_from_slice(&self.states[..frames]);
        true
    }

    /// Hands the old side in `side_buffer` to the splice. `starts` says that the new side starts
    /// on its material's first frame, where it enters at full.
    fn splice_old_side(&mut self, starts: bool) {
        let entry = if starts { Entry::Full } else { Entry::Faded };
        // The buffer is of the splice's width and of its length, which it refuses nothing of.
        if let Ok(old) = Planes::new(&self.side_buffer, self.channels) {
            let _ = self.splice.jump(old, entry);
        }
        self.tail_frames = COMPOSE_AHEAD_FRAMES;
    }

    /// Composes `frames` frames from `from`, at most [`COMPOSE_AHEAD_FRAMES`], into
    /// `self.piece_buffer`, their states into `self.states`.
    fn compose<M: FrameSource<F>, E: ClipRenderer<F, M>>(
        &mut self,
        frame_source: &mut M,
        clip_renderer: &mut E,
        transport: &Transport,
        clip: Option<&PreparedConfig<F, M::Audio>>,
        from: Frame,
        frames: usize,
    ) {
        states_along_transport(
            transport,
            clip,
            from,
            &mut self.states[..=frames],
            &mut self.segment_hint,
        );
        if let Some(clip) = clip {
            frame_source.mark_states_not_loaded(clip, &mut self.states[..=frames]);
        }
        let map = clip.and_then(|clip| clip.map.as_ref());
        let mut done = 0;
        let mut spliced = self.is_next_joined;
        for at in 0..frames {
            let state = self.states[at];
            let joined = std::mem::take(&mut self.is_next_joined);
            let has_tail = !joined && self.tail_frames > 0;
            let mut starts_splice = joined;
            let mut splice_lacks_pages = std::mem::take(&mut self.is_next_lacking);
            if !joined
                && clip_renderer.is_new_side(&self.last_state, &state, map, from + Samples::new(at))
            {
                self.render_side(
                    frame_source,
                    clip_renderer,
                    transport,
                    clip,
                    from,
                    done..at,
                    frames,
                    (spliced, true),
                );
                (done, spliced) = (at, true);
                splice_lacks_pages |= self.render_old_side(
                    frame_source,
                    clip_renderer,
                    transport,
                    clip,
                    from + Samples::new(at),
                );
                self.splice_old_side(state.is_at_sample_start());
                starts_splice = true;
            }
            self.last_state = state;
            if state.sounds || self.tail_frames > 0 {
                self.silent_frames = 0;
            } else {
                self.silent_frames = self.silent_frames.saturating_add(1);
            }
            self.states[at].starts_splice = starts_splice;
            self.states[at].splice_lacks_pages = splice_lacks_pages;
            self.states[at].is_clear_of_tails = !joined && !has_tail;
            self.tail_frames = self.tail_frames.saturating_sub(1);
        }
        let (last, next) = (&self.states[frames - 1], &self.states[frames]);
        let jumps = clip_renderer.is_new_side(last, next, map, from + Samples::new(frames));
        self.render_side(
            frame_source,
            clip_renderer,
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
        reason = "the frame source, the renderer and what they render are borrowed apart"
    )]
    fn render_side<M: FrameSource<F>, E: ClipRenderer<F, M>>(
        &mut self,
        frame_source: &mut M,
        clip_renderer: &mut E,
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
                    last.position_after(1)
                } else {
                    self.states[span.end].position
                };
                self.positions[len] = PlaybackPosition::new(goes);
                let first = from + Samples::new(span.start);
                let side = SpliceSide {
                    transport,
                    roll: TransportRoll::of(transport.at(first)),
                    clip,
                    is_old_side: false,
                    is_crossfaded: spliced,
                    first_frame: first,
                    positions: &self.positions[..=len],
                };
                clip_renderer.render(frame_source, side, &mut self.side_buffer, &mut self.missing);
                if E::TIED_TO_TRANSPORT_ROLL {
                    let marks = self.missing[..len].iter();
                    for (state, &is_changed_by_missing_pages) in
                        self.states[span.clone()].iter_mut().zip(marks)
                    {
                        state.is_changed_by_missing_pages = is_changed_by_missing_pages;
                    }
                }
                let states = &self.states[span.clone()];
                for plane in self.side_buffer.chunks_exact_mut(len).take(width) {
                    for (sample, state) in plane.iter_mut().zip(states) {
                        *sample *= F::from_design(state.gain);
                    }
                }
            }
            None => self.side_buffer[..width * len].fill(F::ZERO),
        }
        let side = Planes::new(&self.side_buffer[..width * len], channels);
        let out = PlanesMut::new(&mut self.spliced_buffer[..width * len], channels);
        // Both are of the splice's width and of one length, which it refuses nothing of.
        if let (Ok(side), Ok(mut out)) = (side, out) {
            let _ = self.splice.compose(side, &mut out);
        }
        for c in 0..width {
            self.piece_buffer[c * frames + span.start..c * frames + span.end]
                .copy_from_slice(&self.spliced_buffer[c * len..(c + 1) * len]);
        }
    }

    /// Writes to `self.side_buffer` the path of the last frame composed run on for
    /// [`COMPOSE_AHEAD_FRAMES`] frames: past the clip's window and its region's end, and silence
    /// where it did not sound. `from` is the frame it runs on from: the one after the last
    /// composed. Returns whether a page that it reads was not in.
    fn render_old_side<M: FrameSource<F>, E: ClipRenderer<F, M>>(
        &mut self,
        frame_source: &mut M,
        clip_renderer: &mut E,
        transport: &Transport,
        clip: Option<&PreparedConfig<F, M::Audio>>,
        from: Frame,
    ) -> bool {
        let prior = self.last_state;
        let Some(clip) = clip.filter(|_| prior.sounds) else {
            self.side_buffer.fill(F::ZERO);
            return false;
        };
        for (k, position) in self.positions.iter_mut().enumerate() {
            *position = PlaybackPosition::new(prior.position_after(k + 1));
        }
        let last = Frame::new(from.get().saturating_sub(1));
        let side = SpliceSide {
            transport,
            roll: TransportRoll::of(transport.at(last)),
            clip,
            is_old_side: true,
            is_crossfaded: false,
            first_frame: from,
            positions: &self.positions,
        };
        self.missing.fill(false);
        clip_renderer.render(frame_source, side, &mut self.side_buffer, &mut self.missing);
        // The level goes on by the place in the window too.
        for plane in self.side_buffer.as_chunks_mut::<COMPOSE_AHEAD_FRAMES>().0 {
            for (k, sample) in plane.iter_mut().enumerate() {
                let on = k as i64 + 1;
                let level = clip.envelope.factor_at(
                    prior.frames_since_start.saturating_add(on),
                    prior.frames_until_end.saturating_sub(on),
                );
                *sample *= F::from_design(level);
            }
        }
        self.missing.contains(&true)
    }

    /// Writes the frames `range` of `out`, the first of them the output frame `from`, and
    /// composes the frames after them. Returns the frames of the
    /// block left silent because their segment was refused, and those a missing page can have
    /// changed.
    #[expect(
        clippy::too_many_arguments,
        reason = "the frame source, the renderer and what they render are borrowed apart"
    )]
    fn render_block<M: FrameSource<F>, E: ClipRenderer<F, M>>(
        &mut self,
        frame_source: &mut M,
        clip_renderer: &mut E,
        transport: &Transport,
        clip: Option<&PreparedConfig<F, M::Audio>>,
        from: Frame,
        out: &mut PlanesMut<'_, F>,
        range: Range<usize>,
    ) -> SilencedFrames {
        let (start, frames) = (range.start, range.len());
        let width = self.channels.count();
        let from = from.get();
        let taken = frames.min(self.ahead_len);
        if let Some(last) = taken.checked_sub(1) {
            self.last_put_out = self.ahead_states[last];
        }
        let has_failed = frame_source.has_failed();
        // A splice's length, or how far a vocoder reads ahead and rings on.
        self.reach.frames_after_missing_page = clip
            .and_then(|clip| clip.vocoder_read_range)
            .map_or(0, |read_range| {
                read_range.frames_changed_after_missing_page()
            })
            .max(COMPOSE_AHEAD_FRAMES);
        let mut silenced = SilencedFrames::default();
        silenced.count(&self.ahead_states[..taken], &mut self.reach, has_failed);
        for c in 0..width {
            out.plane_mut(c)[start..start + taken]
                .copy_from_slice(&self.ahead[c * COMPOSE_AHEAD_FRAMES..][..taken]);
            self.ahead.copy_within(
                c * COMPOSE_AHEAD_FRAMES + taken..c * COMPOSE_AHEAD_FRAMES + self.ahead_len,
                c * COMPOSE_AHEAD_FRAMES,
            );
        }
        self.ahead_states.copy_within(taken..self.ahead_len, 0);
        self.ahead_len -= taken;
        let mut done = taken;
        while done < frames {
            let len = COMPOSE_AHEAD_FRAMES.min(frames - done);
            self.compose(
                frame_source,
                clip_renderer,
                transport,
                clip,
                Frame::new(from + done as u64),
                len,
            );
            for c in 0..width {
                out.plane_mut(c)[start + done..start + done + len]
                    .copy_from_slice(&self.piece_buffer[c * len..][..len]);
            }
            silenced.count(&self.states[..len], &mut self.reach, has_failed);
            self.last_put_out = self.states[len - 1];
            done += len;
        }
        let next = Frame::new(from + frames as u64);
        self.ahead_composed_for = (TransportRoll::of(transport.at(next)), next);
        let len = COMPOSE_AHEAD_FRAMES - self.ahead_len;
        if len > 0 {
            let at = from + frames as u64 + self.ahead_len as u64;
            self.compose(
                frame_source,
                clip_renderer,
                transport,
                clip,
                Frame::new(at),
                len,
            );
            for c in 0..width {
                self.ahead
                    [c * COMPOSE_AHEAD_FRAMES + self.ahead_len..(c + 1) * COMPOSE_AHEAD_FRAMES]
                    .copy_from_slice(&self.piece_buffer[c * len..][..len]);
            }
            self.ahead_states[self.ahead_len..].copy_from_slice(&self.states[..len]);
            self.ahead_len = COMPOSE_AHEAD_FRAMES;
        }
        let last = Frame::new(next.get() + COMPOSE_AHEAD_FRAMES as u64 - 1);
        self.ahead_last_roll = TransportRoll::of(transport.at(last));
        silenced
    }
}

/// How far what a missing page changes reaches, carried from frame to frame of the output.
#[derive(Clone, Copy, Debug, Default)]
struct MissingReach {
    /// The frames from the next one put out that it can have changed.
    frames: usize,
    /// Whether the last frame put out sounded.
    was_sounding: bool,
    /// How far what a missing page changes reaches in the clip composed last: a splice's length,
    /// or how far a vocoder reads ahead and rings on.
    frames_after_missing_page: usize,
}

/// The frames of a block that are not the song's for a cause the node counts.
#[derive(Clone, Copy, Debug, Default)]
struct SilencedFrames {
    speed_refused: usize,
    not_loaded: usize,
}

impl SilencedFrames {
    /// Adds those of `states`, the states of frames emitted.
    ///
    /// A frame that lacked a page begins `reach` anew, as does a splice whose old side lacked
    /// one, or that starts within it. Once the source has failed what is not loaded will not
    /// come, so only what sounded up to there begins it: the fade out of that sound is counted,
    /// and nothing after.
    fn count(&mut self, states: &[FrameState], reach: &mut MissingReach, has_failed: bool) {
        self.speed_refused += states.iter().filter(|s| s.is_speed_refused).count();
        for state in states {
            let was_sounding = std::mem::replace(&mut reach.was_sounding, state.sounds);
            let begins = !has_failed || was_sounding;
            if (state.is_not_loaded || state.is_changed_by_missing_pages) && begins {
                // This frame and a splice's length after it, or a vocoder's reach, as a splice
                // that the loaded clip starts on the next frame reaches that far. A failed clip
                // is held to none, and ends with its fade.
                let after = if has_failed {
                    COMPOSE_AHEAD_FRAMES
                } else {
                    reach.frames_after_missing_page.max(COMPOSE_AHEAD_FRAMES) + 1
                };
                reach.frames = after.max(reach.frames);
            } else if state.starts_splice
                && (state.splice_lacks_pages && begins || reach.frames > 0)
            {
                let after = if has_failed {
                    COMPOSE_AHEAD_FRAMES
                } else {
                    reach.frames_after_missing_page.max(COMPOSE_AHEAD_FRAMES)
                };
                reach.frames = after.max(reach.frames);
            }
            if reach.frames > 0 {
                self.not_loaded += 1;
                reach.frames -= 1;
            }
        }
    }
}

/// What wakes a node that reported idle, beside something new to read.
#[derive(Clone, Copy)]
pub(crate) struct WakeCondition {
    /// The output frame of the call that reported. A committed latency change that moves the
    /// output frame back over it wakes the node, which may sound there.
    pub(crate) reported_at: Frame,
    /// The first output frame a block must be short of for the node to stay asleep: what the
    /// clip may next sound at, less the material's lead. `None` where nothing comes.
    pub(crate) wake_before: Option<Frame>,
}

impl WakeCondition {
    /// Woken by something new to read alone, as a stopped transport's clip is.
    pub(crate) const UNTIL_PUBLICATION: Self = Self {
        reported_at: Frame::ZERO,
        wake_before: None,
    };

    fn is_due(self, output_frame: Frame, block_frames: Samples) -> bool {
        let end = output_frame.get().saturating_add(block_frames.get() as u64);
        output_frame < self.reported_at || self.wake_before.is_some_and(|until| until.get() < end)
    }

    /// How long a node may sleep under `transport` after a block of `frames` frames at `from` with
    /// silence composed ahead of it: `None` where the clip is, or is about to be, where it may
    /// sound, and while a change is queued.
    ///
    /// A sleeping clip renders what it would if it were run in every block. A queued change is
    /// primed for from a priming's length ahead of it, which a clip run in every block does while
    /// it is silent still, and one thing after another where its start is primed for too: no one
    /// frame to wake at says that, so the node stays awake until the change has come.
    fn after_silent_block<F: Float, A>(
        transport: &Transport,
        clip: Option<&PreparedConfig<F, A>>,
        lead: u64,
        from: Frame,
        frames: Samples,
    ) -> Option<Self> {
        let next = from + frames;
        let now = transport.at(next);
        if now.next_change().is_some() {
            return None;
        }
        if now.roll_frame().is_none() {
            return Some(Self::UNTIL_PUBLICATION);
        }
        // The frames before this one are composed, and silent.
        let composed = next + Samples::new(COMPOSE_AHEAD_FRAMES);
        let until = match clip.and_then(|clip| next_sounding_frame(transport, clip, composed)) {
            Some((sounds, _)) => {
                // One already past was got ready for, or will not be.
                let until = Frame::new(sounds.get().saturating_sub(lead));
                (until >= next).then_some(Some(until))?
            }
            None => None,
        };
        Some(Self {
            reported_at: from,
            wake_before: until,
        })
    }
}

/// The transport a clip at `frame` gets ready for: the one in force there while it rolls, and while
/// it is stopped the one that starts next. Where none does, that is the last one queued: a later
/// play starts from its place.
pub(crate) fn transport_to_prepare_for(transport: &Transport, frame: Frame) -> &Transport {
    let end = Frame::new(u64::MAX);
    let mut rolls = transport.spans(frame..end).map(|(_, now)| now);
    rolls
        .find(|now| now.roll_frame().is_some())
        .unwrap_or_else(|| transport.at(end))
}

/// What a processor reports to its controls of readiness: the request it is ready for.
///
/// The answer stays until the request changes. A loop's wrap, a queued change that comes due and
/// a page that comes late change none of it: what they cost is counted in the losses.
pub(crate) struct ReadinessReport {
    /// The request the clip is ready for, or [`ReadinessRequest::NONE`].
    ready_request: SeqLockWriter<[u64; 3]>,
    /// Closed when the processor is dropped, by which the controls see that the node is gone.
    _processor_alive: GaugeWriter<u64>,
}

impl ReadinessReport {
    pub(crate) fn new(
        ready_request: SeqLockWriter<[u64; 3]>,
        processor_alive: GaugeWriter<u64>,
    ) -> Self {
        Self {
            ready_request,
            _processor_alive: processor_alive,
        }
    }

    /// Takes in, after a block, what the clip is asked to be ready for and whether it has what that
    /// takes. Returns whether it has become ready for it.
    fn update(&mut self, request: Option<ReadinessRequest>, has_what_it_needs: bool) -> bool {
        let request = request.map(ReadinessRequest::to_words);
        if request.is_some() && self.ready_request.last() == request {
            return false;
        }
        match request.filter(|_| has_what_it_needs) {
            Some(request) => {
                self.ready_request.write(request);
                true
            }
            None => {
                // A request can come back, as a host's restored song does: it is asked anew.
                self.clear();
                false
            }
        }
    }

    fn clear(&mut self) {
        let none = ReadinessRequest::NONE;
        if self.ready_request.last().is_some_and(|last| last != none) {
            self.ready_request.write(none);
        }
    }
}

/// The processor of a [`Clip`](crate::Clip).
pub(crate) struct ClipProcessor<F: Float, M: FrameSource<F>, E: ClipRenderer<F, M> = DirectRenderer>
{
    pub(crate) published_configs: PublishedValueReader<PublishedConfig<F, M::Audio>>,
    pub(crate) transport: SyncedTransport,
    pub(crate) playback: ClipPlayback<F, M, E>,
}

/// What plays the value along the transport.
pub(crate) struct ClipPlayback<F: Float, M: FrameSource<F>, E: ClipRenderer<F, M>> {
    pub(crate) clip_renderer: E,
    pub(crate) output: AudioOutput,
    pub(crate) frame_source: M,
    /// The `audio_version` of the value composed from last.
    pub(crate) audio_version: u64,
    /// The `placement_version` of that value.
    pub(crate) placement_version: u64,
    pub(crate) spliced_output: SplicedOutput<F>,
    pub(crate) out_of_range: CounterWriter<Samples>,
    pub(crate) other_rate: CounterWriter<Samples>,
    /// What the controls are told of readiness.
    pub(crate) readiness: ReadinessReport,
    /// The retries asked for, as of the last block: another one wakes a node that sleeps.
    pub(crate) seen_retry_count: u64,
    /// What the last report of idle wakes for.
    pub(crate) sleep: WakeCondition,
}

impl<F: Float, M: FrameSource<F>, E: ClipRenderer<F, M>> DrainArrivals for ClipPlayback<F, M, E> {
    fn drain(&mut self) {
        self.frame_source.drain();
    }
}

impl<F: Float, M: FrameSource<F>, E: ClipRenderer<F, M>> ClipPlayback<F, M, E> {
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
            self.spliced_output.clear();
            self.clip_renderer.clear();
            self.readiness.clear();
            // Ready, as nothing changes until the next transport: who waits looks again.
            if moved {
                self.frame_source.notify_ready();
            }
            self.sleep = WakeCondition::UNTIL_PUBLICATION;
            io.report_idle();
            return;
        };
        let published = moved || set;
        let stopped = transport.at(next).roll_frame().is_none();
        let clip = value.clip.as_ref();
        let replaced = value.audio_version != self.audio_version;
        self.audio_version = value.audio_version;
        if replaced {
            self.clip_renderer.on_audio_replaced();
        }
        if value.placement_version != self.placement_version {
            self.placement_version = value.placement_version;
            self.clip_renderer.on_placement_changed();
        }
        if published || !follows || self.spliced_output.waits_for_pages() {
            self.spliced_output.recompose_if_changed(
                &mut self.frame_source,
                &mut self.clip_renderer,
                transport,
                clip,
                from,
                replaced,
            );
        }
        // Read before the block looks at what it has: a retry asked for later is another request.
        self.seen_retry_count = self.frame_source.retry_count();
        // A block is composed and got ready for a piece at a time, each ending where the
        // renderer's grid has an edge, or where the block ends: what is primed for and by when
        // does not depend on how the frames are asked for.
        let mut silenced = SilencedFrames::default();
        let mut done = 0;
        let primed = loop {
            let first = from + Samples::new(done);
            let to_edge = self.clip_renderer.frames_to_grid_edge(first);
            let len = to_edge.min(frames.get() - done);
            let piece = self.spliced_output.render_block(
                &mut self.frame_source,
                &mut self.clip_renderer,
                transport,
                clip,
                first,
                &mut out,
                done..done + len,
            );
            silenced.speed_refused += piece.speed_refused;
            silenced.not_loaded += piece.not_loaded;
            let primed = self.clip_renderer.prepare_ahead(
                &mut self.frame_source,
                ComposedBlock {
                    transport,
                    clip,
                    from: first,
                    frames: Samples::new(len),
                    is_silent_ahead: self.spliced_output.silent_frames >= COMPOSE_AHEAD_FRAMES,
                    has_new_publication: published && done == 0,
                },
            );
            done += len;
            if done >= frames.get() {
                break primed;
            }
        };
        if silenced.speed_refused > 0 {
            self.out_of_range.add(Samples::new(silenced.speed_refused));
        }
        if silenced.not_loaded > 0 {
            self.frame_source.count_not_loaded(silenced.not_loaded);
        }
        let waits_for_pages = self.spliced_output.waits_for_pages();
        // Whether all that the clip needs from here has been made: what decides whether it goes on
        // priming and looking for pages, or may sleep.
        let has_what_it_needs = primed
            && !self.frame_source.is_retrying()
            && (clip.is_none()
                || self.frame_source.is_prepared_for(
                    transport,
                    value.config_version,
                    stopped,
                    transport.at(next).next_change().is_some(),
                    waits_for_pages,
                ));
        let request = transport.revision().map(|revision| ReadinessRequest {
            revision: revision.get(),
            config_version: value.config_version,
            retry_count: self.seen_retry_count,
        });
        if self.readiness.update(request, has_what_it_needs) {
            self.frame_source.notify_ready();
        }
        self.frame_source.note_block_end(next);
        // The frames ahead are silence, and a stopped transport gives no more sound; a rolling one
        // gives none before what `next_sounding_frame` says. A clip that is not prepared yet goes on
        // looking for its pages.
        if self.frame_source.is_silent_until_retry()
            && self.spliced_output.silent_frames >= COMPOSE_AHEAD_FRAMES
            && self.spliced_output.reach.frames == 0
        {
            // A failed clip with nothing loaded costs nothing until a retry sends it pages, or
            // a new transport or config is heard of.
            self.sleep = WakeCondition::UNTIL_PUBLICATION;
            self.spliced_output.clear();
            io.report_idle();
        } else if has_what_it_needs
            && self.spliced_output.silent_frames >= COMPOSE_AHEAD_FRAMES
            && !self.spliced_output.has_affected_ahead()
        {
            // Asleep, the frames composed are dropped: none is left that would be counted.
            let lead = self.frame_source.wake_lead_frames();
            let sleep = WakeCondition::after_silent_block(transport, clip, lead, from, frames);
            if let Some(sleep) = sleep {
                self.sleep = sleep;
                self.spliced_output.clear();
                io.report_idle();
            }
        }
    }
}

impl<F: Float, M: FrameSource<F>, E: ClipRenderer<F, M>> Processor<F> for ClipProcessor<F, M, E> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let from = io.output_frame();
        let block = from..from + io.block_frames();
        let Self {
            published_configs,
            transport,
            playback,
        } = self;
        playback.frame_source.read_ahead_offline(from);
        drain_then_borrow(playback, |playback| {
            published_configs.read_new(from, |value, set| {
                transport.read_new(block, |transport, moved| {
                    playback.process(io, value, transport, (moved, set));
                });
            });
        });
    }

    fn end(&mut self, io: &mut Io<'_, '_, F>) {
        let mut out = io.audio_output(self.playback.output);
        let spliced_output = &self.playback.spliced_output;
        let frames = out.frames().get();
        let faded = frames.min(spliced_output.ahead_len);
        let mut silenced = SilencedFrames::default();
        let mut reach = spliced_output.reach;
        silenced.count(
            &spliced_output.ahead_states[..faded],
            &mut reach,
            self.playback.frame_source.has_failed(),
        );
        for c in 0..out.channels().count() {
            let ready = &spliced_output.ahead[c * COMPOSE_AHEAD_FRAMES..];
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
        if silenced.not_loaded > 0 {
            self.playback
                .frame_source
                .count_not_loaded(silenced.not_loaded);
        }
    }

    fn wakes(&mut self, output_frame: Frame, block_frames: Samples) -> bool {
        self.playback.sleep.is_due(output_frame, block_frames)
            || self.transport.wakes(output_frame, block_frames)
            || self.published_configs.has_new_value()
            || self.playback.frame_source.has_arrivals()
            || self.playback.frame_source.has_retry_to_read()
            || self.playback.frame_source.retry_count() != self.playback.seen_retry_count
    }
}

const _: () = assert!(COMPOSE_AHEAD_FRAMES == u64::BITS as usize);
