//! The reading of a streamed clip: the node's work, which a graph runs away from the audio thread.
//! In an offline render the node runs it itself, and reports its errors itself.

use crate::ClipSourceError;
use core::ops::Range;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use arc_lend::Publisher;
use tutti_graph_controls::PublishedValueReader;
use tutti_graph_node::{BackgroundWork, Due, ErrorReporter, WorkContext, WorkError};
use tutti_graph_transport::TransportSource;
use tutti_rt_metrics::{Counter, Gauge};
use tutti_rt_panic::catch;
use tutti_stream::{Fault, FeedError, Feeder, FillProgress, LoadRequest, ResampledSource};
use tutti_timeline::{Playback, Transport};
use tutti_units::{Beat, Frame, SampleRate, Samples, Seconds};

use crate::check::{LoadedAudio, PreparedConfig, PublishedConfig};
use crate::config::ClipFloat;
use crate::place::next_sounding_frame;
use crate::processor::{TransportRoll, transport_to_prepare_for};
use crate::reopening::ReopeningSource;
use crate::source_spans::spans_read;
use crate::streamed::{READ_MARGIN_FRAMES, ReadinessSpans, StreamState};

/// What a streamed clip reads: its source at the graph's rate.
pub(crate) type ResampledClipSource<F> = ResampledSource<F, ReopeningSource<F>>;

/// How long after finding no room for a page the work is asked again: the node gives pages back
/// as it renders.
const NO_ROOM_INTERVAL: Duration = Duration::from_millis(10);
/// How often a clip with all it needs looks again while the song plays.
const CHECK_INTERVAL_PLAYING: Duration = Duration::from_millis(250);
/// And while it is stopped, where a change wakes it.
const CHECK_INTERVAL_STOPPED: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NextStep {
    Now,
    Soon,
    Later,
}

/// What a [`ClipWork`] planned from last.
struct LastPlan {
    transport: Arc<Transport>,
    /// Whether it was stopped where the node was.
    stopped: bool,
    /// The changes of the transport that had come where the node was.
    change_count: u64,
    config_version: u64,
    cues_generation: u32,
}

impl LastPlan {
    fn is_of_transport(&self, transport: &Arc<Transport>) -> bool {
        // A host's transport is a new one each time it is asked for.
        Arc::ptr_eq(&self.transport, transport) || self.transport == *transport
    }
}

/// What a [`ClipWork`] is made of.
pub(crate) struct ClipWorkParts<F: ClipFloat> {
    pub(crate) feeder: Feeder<F, ResampledClipSource<F>>,
    pub(crate) transport: TransportSource,
    pub(crate) published_configs: PublishedValueReader<PublishedConfig<F>>,
    pub(crate) cues: PublishedValueReader<Arc<[Beat]>>,
    /// Where the node is: see [`AudioInPages`](crate::frame_source::AudioInPages).
    pub(crate) node_position: Gauge<u64>,
    /// What has to be loaded for the node to be ready.
    pub(crate) readiness_spans: Publisher<Option<ReadinessSpans>>,
    pub(crate) stream_state: Arc<StreamState>,
    /// The frames the node has been short of.
    pub(crate) frames_not_loaded: Counter<Samples>,
    pub(crate) rate: SampleRate,
    /// The output frames planned ahead.
    pub(crate) lookahead_frames: u64,
    /// The output frames kept from a target on.
    pub(crate) jump_margin_frames: u64,
    /// The bytes of one page.
    pub(crate) page_bytes: usize,
    /// The number [`StreamState::start_new_work`] gave this work.
    pub(crate) work_number: usize,
    /// What a node that reads for itself reports its errors with: a graph gets those of a work
    /// it runs from the work.
    pub(crate) error_reporter: Option<ErrorReporter>,
}

pub(crate) struct ClipWork<F: ClipFloat> {
    parts: ClipWorkParts<F>,
    /// The last frame the graph says it has rendered.
    first_unrendered_frame: Frame,
    /// The source frames of the plan made last, in the order they are needed.
    planned_spans: Vec<Range<Samples>>,
    /// The frame that plan starts at, where its spans depend on it, and how far it got from
    /// there.
    planned_extent: (Option<u64>, u64),
    /// The spans of the plan that a stopped node needs: the first ones.
    stopped_span_count: usize,
    /// The source frames each place playback can jump to reads.
    jump_target_spans: Vec<Vec<Range<Samples>>>,
    /// The one among them that readiness waits for while a change waits: where it moves to, or
    /// the start of a loop.
    target_to_wait_for: Option<usize>,
    last_plan: Option<LastPlan>,
    /// The output frame up to which everything requested has been sent, under `last_plan`.
    sent_until: Option<u64>,
    next_step: NextStep,
    /// The frames the node had missed when it was last filled.
    not_loaded_seen: usize,
    /// Whether the processor is gone.
    is_processor_gone: bool,
}

/// What is planned from.
struct PlanInput<'a> {
    transport: &'a Transport,
    rate: SampleRate,
    lookahead_frames: u64,
    jump_margin_frames: u64,
}

impl PlanInput<'_> {
    /// Lists the source frames read from each place playback can jump to, the most urgent first:
    /// the loop's start, the queued jump and the cues. Returns where in the list the one that
    /// readiness waits for is: the queued jump's, or with none the first queued loop's start.
    fn jump_targets<F: ClipFloat>(
        &self,
        clip: Option<&PreparedConfig<F, LoadedAudio<F>>>,
        cues: &[Beat],
        from: Frame,
        targets: &mut Vec<Vec<Range<Samples>>>,
    ) -> Option<usize> {
        let transport = self.transport;
        targets.clear();
        let clip = clip.filter(|_| transport.sample_rate() == self.rate)?;
        let now = transport.at(from);
        let loop_start = now.loop_region().map(|region| (now, region.start()));
        // The first queued change that starts the transport or moves it while it rolls.
        let end = Frame::new(u64::MAX);
        let jump = transport
            .spans(from..end)
            .find(|(_, then)| {
                TransportRoll::of(then).is_some_and(|roll| Some(roll) != TransportRoll::of(now))
            })
            .map(|(span, then)| (then, then.position_at(span.start).beat));
        // With no move queued, the first queued loop takes its place: its wrap goes to the start.
        let jump = jump.or_else(|| {
            transport.spans(from..end).find_map(|(_, then)| {
                let region = then.loop_region()?;
                (now.loop_region() != Some(region)).then(|| (then, region.start()))
            })
        });
        let to_wait_for = jump.map(|_| usize::from(loop_start.is_some()));
        let cues = cues.iter().map(|beat| (now, *beat));
        for (then, beat) in [loop_start, jump].into_iter().flatten().chain(cues) {
            // What plays from the beat, as a transport that had just come to it. Nothing for a
            // beat that is not finite.
            let playing = Playback::Playing {
                since: Frame::ZERO,
                from: beat,
            };
            let mut spans = Vec::new();
            if let Ok(there) = then.clone().with_playback(playing) {
                spans_read(&there, clip, 0..self.jump_margin_frames, &mut spans);
            }
            targets.push(spans);
        }
        to_wait_for
    }

    /// `clip`, if it keeps its pitch and the transport is at the clip's rate.
    fn kept_pitch_clip<'c, F: ClipFloat>(
        &self,
        clip: Option<&'c PreparedConfig<F, LoadedAudio<F>>>,
    ) -> Option<&'c PreparedConfig<F, LoadedAudio<F>>> {
        clip.filter(|clip| {
            clip.vocoder_read_range.is_some() && self.transport.sample_rate() == self.rate
        })
    }

    /// Adds what a vocoder is primed with for where the clip next sounds after `from`, however far
    /// off that is. Under a stopped transport that never comes there, as with a loop before the
    /// clip, it is the clip's start.
    fn plan_priming_reads<F: ClipFloat>(
        &self,
        clip: &PreparedConfig<F, LoadedAudio<F>>,
        from: Frame,
        spans: &mut Vec<Range<Samples>>,
    ) {
        let margin = self.jump_margin_frames;
        if let Some((sounds, now)) = next_sounding_frame(self.transport, clip, from) {
            let sounds = sounds.get();
            spans_read(now, clip, sounds..sounds.saturating_add(margin), spans);
            return;
        }
        // Nowhere under the transport: a play from where it comes to stand, past any loop.
        let last = self.transport.at(Frame::new(u64::MAX));
        let Playback::Stopped { beat } = last.playback() else {
            return;
        };
        let playing = Playback::Playing {
            since: Frame::ZERO,
            from: if beat < clip.start { clip.start } else { beat },
        };
        if let Ok(there) = last.clone().with_loop(None)
            && let Ok(there) = there.with_playback(playing)
        {
            spans_read(&there, clip, 0..margin, spans);
        }
    }

    /// Fills `spans` with what the node reads from the output frame `from` on. Returns the frame
    /// the plan got to, and how many of the first spans a stopped node needs.
    fn plan_reads<F: ClipFloat>(
        &self,
        clip: Option<&PreparedConfig<F, LoadedAudio<F>>>,
        from: u64,
        spans: &mut Vec<Range<Samples>>,
    ) -> (u64, usize) {
        let transport = self.transport;
        spans.clear();
        let to = from.saturating_add(self.lookahead_frames);
        let Some(clip) = clip.filter(|_| transport.sample_rate() == self.rate) else {
            return (to, 0);
        };
        // What a play would read is planned as though a transport that stays stopped played from
        // `since`. Its beat is finite, so it can.
        let play = |now: &Transport, since: Frame| {
            let from = now.position_at(since).beat;
            let playing = Playback::Playing { since, from };
            now.clone().with_playback(playing).ok()
        };
        let next = transport_to_prepare_for(transport, Frame::new(from));
        // What a stopped transport's play reads first is planned first: the margin from its place,
        // or the lookahead where that is shorter. The node is prepared once it has it.
        if transport.at(Frame::new(from)).roll_frame().is_none() {
            let since = next
                .roll_frame()
                .map_or(from, |frame| frame.get().max(from));
            let first =
                since..since.saturating_add(self.jump_margin_frames.min(self.lookahead_frames));
            match next.roll_frame() {
                Some(_) => spans_read(next, clip, first, spans),
                None => play(next, Frame::new(from))
                    .map_or(to, |rolls| spans_read(&rolls, clip, first, spans)),
            };
            if clip.vocoder_read_range.is_some() {
                self.plan_priming_reads(clip, Frame::new(from), spans);
            }
        }
        let first = spans.len();
        for (span, now) in transport.spans(Frame::new(from)..Frame::new(to)) {
            let (start, end) = (span.start.get(), span.end.get());
            if now.roll_frame().is_some() {
                let reached = spans_read(now, clip, start..end, spans);
                if reached < end {
                    return (reached, first);
                }
            } else if transport_to_prepare_for(transport, span.start)
                .roll_frame()
                .is_none()
            {
                // It stays stopped.
                let last = transport.at(Frame::new(u64::MAX));
                let reached = play(last, span.start)
                    .map_or(to, |rolls| spans_read(&rolls, clip, start..to, spans));
                return (reached, first);
            }
        }
        (to, first)
    }
}

impl<F: ClipFloat> ClipWork<F> {
    pub(crate) fn new(parts: ClipWorkParts<F>) -> Self {
        parts.stream_state.memory_bytes.store(0, Relaxed);
        parts
            .stream_state
            .jump_targets_without_room
            .store(0, Relaxed);
        Self {
            parts,
            first_unrendered_frame: Frame::ZERO,
            planned_spans: Vec::new(),
            planned_extent: (None, 0),
            stopped_span_count: 0,
            jump_target_spans: Vec::new(),
            target_to_wait_for: None,
            last_plan: None,
            sent_until: None,
            next_step: NextStep::Now,
            not_loaded_seen: 0,
            is_processor_gone: false,
        }
    }

    /// The output frame the node is at.
    fn node_frame(&self) -> Frame {
        Frame::new(self.parts.node_position.get().saturating_sub(1))
            .max(self.first_unrendered_frame)
    }

    /// The time until the node runs out of what has been sent.
    fn time_until_empty(&self) -> Seconds {
        let from = self.node_frame().get();
        let left = self.sent_until.map_or(0, |end| end.saturating_sub(from));
        Seconds::new(left as f64 / self.parts.rate.get())
    }

    /// Returns whether something has changed that the last plan did not know.
    fn is_plan_outdated(&mut self) -> bool {
        let Some(last_plan) = &self.last_plan else {
            return true;
        };
        let parts = &mut self.parts;
        !last_plan.is_of_transport(&parts.transport.current())
            || parts.published_configs.peek(|value| value.config_version)
                != last_plan.config_version
            || parts
                .cues
                .peek_with_generation(|_, generation| generation.get())
                != last_plan.cues_generation
            || parts.frames_not_loaded.get().get() != self.not_loaded_seen
    }

    /// Takes one step of what the node reads ahead: at most one page read and sent.
    fn fill(&mut self) -> Result<FillProgress, FeedError> {
        let transport = self.parts.transport.current();
        let node = self.node_frame();
        let now = transport.at(node);
        let stopped = now.roll_frame().is_none();
        let changes = now.change_count();
        self.not_loaded_seen = self.parts.frames_not_loaded.get().get();
        // While the transport rolls the node says where it is.
        let from = match now.playback() {
            Playback::Playing { since, .. } => node.max(since).get(),
            Playback::Stopped { .. } => node.get(),
        };
        // The plan is kept while the transport, the value and the window stay. Stopped with
        // nothing queued, it reads the same from any frame.
        let start = (!stopped || now.next_change().is_some()).then_some(from);
        let input = PlanInput {
            transport: &transport,
            rate: self.parts.rate,
            lookahead_frames: self.parts.lookahead_frames,
            jump_margin_frames: self.parts.jump_margin_frames,
        };
        let cues = &mut self.parts.cues;
        let needed = &self.parts.readiness_spans;
        let (last_plan, covered) = (&self.last_plan, &mut self.sent_until);
        let (spans, targets) = (&mut self.planned_spans, &mut self.jump_target_spans);
        let (window_of_spans, first) = (&mut self.planned_extent, &mut self.stopped_span_count);
        let to_wait_for = &mut self.target_to_wait_for;
        let (number, cue_generation) = self.parts.published_configs.peek(|value| {
            cues.peek_with_generation(|cues, generation| {
                let generation = generation.get();
                let same = last_plan.as_ref().is_some_and(|last_plan| {
                    last_plan.is_of_transport(&transport)
                        && last_plan.config_version == value.config_version
                        && last_plan.stopped == stopped
                });
                if !same {
                    *covered = None;
                }
                // New cues, and a queued change that has come, change the targets and nothing of
                // what is about to sound.
                let same_targets = same
                    && last_plan.as_ref().is_some_and(|last_plan| {
                        last_plan.cues_generation == generation && last_plan.change_count == changes
                    });
                let clip = value.clip.as_ref();
                if !same_targets {
                    *to_wait_for = input.jump_targets(clip, cues, node, targets);
                }
                if !same || window_of_spans.0 != start {
                    let (to, needs) = input.plan_reads(clip, from, spans);
                    // Rolling, it comes after what is about to sound: a vocoder is primed for where
                    // a clip next sounds as soon as those pages are in. Stopped, `plan_reads` has
                    // planned it among what the node has to have.
                    if !stopped && let Some(clip) = input.kept_pitch_clip(clip) {
                        input.plan_priming_reads(clip, Frame::new(from), spans);
                    }
                    *window_of_spans = (start, to - from);
                    *first = needs;
                }
                if !same || !same_targets {
                    let play = if stopped { &spans[..*first] } else { &[] };
                    let moved_to = to_wait_for.and_then(|index| targets.get(index));
                    needed.publish(Some(ReadinessSpans {
                        transport: Arc::clone(&transport),
                        config_version: value.config_version,
                        spans: play
                            .iter()
                            .chain(moved_to.into_iter().flatten())
                            .cloned()
                            .collect(),
                    }));
                }
                (value.config_version, generation)
            })
        });
        let to = from.saturating_add(self.planned_extent.1);
        self.last_plan = Some(LastPlan {
            transport,
            stopped,
            change_count: changes,
            config_version: number,
            cues_generation: cue_generation,
        });
        let mut ahead = LoadRequest::new(&self.planned_spans);
        let mut targets: Vec<_> = self
            .jump_target_spans
            .iter()
            .map(|spans| LoadRequest::new(spans))
            .collect();
        let filled = self.parts.feeder.fill(&mut ahead, &mut targets);
        let memory = self.parts.feeder.buffers() * self.parts.page_bytes;
        self.parts.stream_state.memory_bytes.store(memory, Relaxed);
        let filled = filled?;
        let refused = targets
            .iter()
            .filter(|target| target.first_not_loaded.is_some())
            .count();
        self.parts
            .stream_state
            .jump_targets_without_room
            .store(refused, Relaxed);
        if filled == FillProgress::Complete && ahead.first_not_loaded.is_none() {
            // The last of the window is what a node is past its block by.
            self.sent_until = Some(to.saturating_sub(READ_MARGIN_FRAMES));
        }
        Ok(filled)
    }

    fn feeder_error(&self) -> WorkError {
        let error = match self.parts.feeder.fault() {
            Some(Fault::Source(error)) => error.clone(),
            Some(Fault::EndedEarly { frame }) => {
                WorkError::new(ClipSourceError::EndedEarly { frame: *frame })
            }
            Some(Fault::Panicked(message)) => {
                WorkError::new(ClipSourceError::Panicked(message.to_string()))
            }
            Some(fault) => WorkError::new(fault.to_string()),
            None => WorkError::new(FeedError::SourceFailed),
        };
        match self.parts.stream_state.sound_name() {
            Some(name) => error.with_name(name),
            None => error,
        }
    }

    /// One step, with a retry that was asked for taken first. A failure is returned once, when
    /// it happens.
    fn take_step(&mut self) -> Result<(), WorkError> {
        if self.parts.stream_state.take_retry() {
            // A panic of a source is caught by `ReopeningSource`, so this is not refused. The
            // fault it clears holds the source's error, whose drop is the program's code.
            let _ = catch(|| self.parts.feeder.retry().is_ok());
            self.last_plan = None;
        }
        if self.parts.stream_state.is_failed() {
            self.next_step = NextStep::Later;
            return Ok(());
        }
        match self.fill() {
            Ok(FillProgress::PageSent) => self.next_step = NextStep::Now,
            Ok(FillProgress::WaitingForReader) => self.next_step = NextStep::Soon,
            Ok(FillProgress::Complete) => self.next_step = NextStep::Later,
            Err(FeedError::ReaderDropped) => self.is_processor_gone = true,
            Err(FeedError::SourceFailed) => {
                let error = self.feeder_error();
                self.parts.stream_state.set_failed(error.clone());
                // A source that ended early has given no error to close it at.
                self.parts.feeder.source_mut().get_mut().close();
                return Err(error);
            }
        }
        Ok(())
    }

    /// Reads all that a node at `frame` needs, for one that reads for itself: it may block and
    /// allocate. `install` takes in the pages sent, and a failure is reported.
    pub(crate) fn read_all_needed(&mut self, frame: Frame, mut install: impl FnMut()) {
        self.first_unrendered_frame = frame;
        let mut waited = 0;
        loop {
            if let Err(error) = self.take_step() {
                if let Some(reporter) = &self.parts.error_reporter {
                    reporter.report(error);
                }
                break;
            }
            if self.parts.stream_state.is_failed() || self.is_processor_gone {
                break;
            }
            install();
            match self.next_step {
                NextStep::Now => waited = 0,
                // What was just installed is answered for on the next step.
                NextStep::Soon if waited < 2 => waited += 1,
                NextStep::Soon | NextStep::Later => break,
            }
        }
    }
}

impl<F: ClipFloat> Drop for ClipWork<F> {
    fn drop(&mut self) {
        self.parts
            .stream_state
            .mark_work_dropped(self.parts.work_number);
    }
}

impl<F: ClipFloat> BackgroundWork for ClipWork<F> {
    fn due(&mut self, cx: &mut WorkContext<'_>) -> Due {
        self.first_unrendered_frame = cx.first_unrendered_frame();
        if self.is_processor_gone {
            return Due::Done;
        }
        if self.parts.stream_state.is_failed() {
            return if self.parts.stream_state.is_retrying() {
                Due::Now {
                    time_left: Seconds::ZERO,
                }
            } else {
                Due::After {
                    wait: CHECK_INTERVAL_STOPPED,
                    time_left: None,
                }
            };
        }
        if self.next_step == NextStep::Now || self.is_plan_outdated() {
            return Due::Now {
                time_left: self.time_until_empty(),
            };
        }
        let playing = self
            .last_plan
            .as_ref()
            .is_some_and(|last_plan| !last_plan.stopped);
        let wait = match self.next_step {
            NextStep::Soon => NO_ROOM_INTERVAL,
            _ if playing => CHECK_INTERVAL_PLAYING,
            _ => CHECK_INTERVAL_STOPPED,
        };
        Due::After {
            wait,
            time_left: playing.then(|| self.time_until_empty()),
        }
    }

    fn step(&mut self, cx: &mut WorkContext<'_>) -> Result<(), WorkError> {
        self.first_unrendered_frame = cx.first_unrendered_frame();
        self.take_step()
    }
}
