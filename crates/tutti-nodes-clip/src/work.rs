//! The reading of a streamed clip: the node's work, which a graph runs away from the audio thread.
//! In an offline render the node runs it itself.

use core::ops::Range;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use arc_lend::Publisher;
use tutti_graph_node::{BackgroundWork, Due, WorkContext, WorkError};
use tutti_nodes_control::{Published, TransportSource};
use tutti_nodes_stream::{Fault, FeedError, Feeder, Filled, Resampled, Wanted};
use tutti_rt_metrics::{Counter, Gauge};
use tutti_timeline::{Playback, Transport};
use tutti_units::{Beat, Frame, SampleRate, Samples, Seconds};

use crate::check::{Prepared, Sound, Stored};
use crate::config::ClipFloat;
use crate::processor::{Roll, prepares_for};
use crate::reopening::Reopening;
use crate::streamed::{BEYOND, Needed, StreamState};
use crate::wanted::wanted;

/// What a streamed clip reads: its source at the graph's rate.
pub(crate) type Stream<F> = Resampled<F, Reopening<F>>;

/// How long after finding no room for a page the work is asked again: the node gives pages back
/// as it renders.
const SOON: Duration = Duration::from_millis(10);
/// How often a clip with all it needs looks again while the song plays.
const WHILE_PLAYING: Duration = Duration::from_millis(250);
/// And while it is stopped, where a change wakes it.
const WHILE_STOPPED: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Next {
    Now,
    Soon,
    Later,
}

#[derive(Debug, thiserror::Error)]
#[error("the source ended at frame {}, before the length it states", .0.get())]
struct EndedEarly(Frame);

/// What a [`ClipWork`] planned from last.
struct Planned {
    transport: Arc<Transport>,
    /// Whether it was stopped where the node was.
    stopped: bool,
    /// The changes of the transport that had come where the node was.
    changes: u64,
    value: u64,
    cues: u32,
}

impl Planned {
    fn follows(&self, transport: &Arc<Transport>) -> bool {
        // A host's transport is a new one each time it is asked for.
        Arc::ptr_eq(&self.transport, transport) || self.transport == *transport
    }
}

/// What a [`ClipWork`] is made of.
pub(crate) struct WorkParts<F: ClipFloat> {
    pub(crate) feeder: Feeder<F, Stream<F>>,
    pub(crate) transport: TransportSource,
    pub(crate) values: Published<Stored<F>>,
    pub(crate) cues: Published<Box<[Beat]>>,
    /// Where the node is: see [`Paged`](crate::material::Paged).
    pub(crate) at: Gauge<u64>,
    /// What a stopped node needs to be prepared.
    pub(crate) needed: Publisher<Option<Needed>>,
    pub(crate) state: Arc<StreamState>,
    /// The frames the node has been short of.
    pub(crate) missing: Counter<Samples>,
    pub(crate) name: Option<Arc<str>>,
    pub(crate) rate: SampleRate,
    /// The output frames planned ahead.
    pub(crate) window: u64,
    /// The output frames kept from a target on.
    pub(crate) kept: u64,
    /// The bytes of one page.
    pub(crate) page_bytes: usize,
    /// The number [`StreamState::reset`] gave this work.
    pub(crate) number: usize,
}

pub(crate) struct ClipWork<F: ClipFloat> {
    parts: WorkParts<F>,
    /// The last frame the graph says it has rendered.
    rendered: Frame,
    /// The source frames of the plan made last, in the order they are needed.
    spans: Vec<Range<Samples>>,
    /// The frame that plan starts at, where its spans depend on it, and how far it got from
    /// there.
    window_of_spans: (Option<u64>, u64),
    /// The spans of the plan that a stopped node needs: the first ones.
    first: usize,
    /// The source frames each place playback can jump to reads.
    targets: Vec<Vec<Range<Samples>>>,
    planned: Option<Planned>,
    /// The output frame up to which everything wanted has been sent, under `planned`.
    covered: Option<u64>,
    next: Next,
    /// The frames the node had missed when it was last filled.
    missed: usize,
    /// Whether the processor is gone.
    is_over: bool,
}

/// What is planned from.
struct Aim<'a> {
    transport: &'a Transport,
    rate: SampleRate,
    window: u64,
    kept: u64,
}

impl Aim<'_> {
    /// Lists the source frames read from each place playback can jump to, the most urgent first:
    /// the loop's start, the queued jump and the cues.
    fn targets<F: ClipFloat>(
        &self,
        clip: Option<&Prepared<F, Sound<F>>>,
        cues: &[Beat],
        from: Frame,
        targets: &mut Vec<Vec<Range<Samples>>>,
    ) {
        let transport = self.transport;
        targets.clear();
        let Some(clip) = clip.filter(|_| transport.sample_rate() == self.rate) else {
            return;
        };
        let now = transport.at(from);
        let loop_start = now.loop_region().map(|region| (now, region.start()));
        // The first queued change that starts the transport or moves it while it rolls.
        let end = Frame::new(u64::MAX);
        let jump = transport
            .spans(from..end)
            .find(|(_, then)| Roll::of(then).is_some_and(|roll| Some(roll) != Roll::of(now)))
            .map(|(span, then)| (then, then.position_at(span.start).beat));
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
                wanted(&there, clip, 0..self.kept, &mut spans);
            }
            targets.push(spans);
        }
    }

    /// Fills `spans` with what the node reads from the output frame `from` on. Returns the frame
    /// the plan got to, and how many of the first spans a stopped node needs.
    fn plan<F: ClipFloat>(
        &self,
        clip: Option<&Prepared<F, Sound<F>>>,
        from: u64,
        spans: &mut Vec<Range<Samples>>,
    ) -> (u64, usize) {
        let transport = self.transport;
        spans.clear();
        let to = from.saturating_add(self.window);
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
        let next = prepares_for(transport, Frame::new(from));
        // What a stopped transport's play reads first is planned first: the margin from its place,
        // or the lookahead where that is shorter. The node is prepared once it has it.
        if transport.at(Frame::new(from)).roll_frame().is_none() {
            let since = next
                .roll_frame()
                .map_or(from, |frame| frame.get().max(from));
            let first = since..since.saturating_add(self.kept.min(self.window));
            match next.roll_frame() {
                Some(_) => wanted(next, clip, first, spans),
                None => play(next, Frame::new(from))
                    .map_or(to, |rolls| wanted(&rolls, clip, first, spans)),
            };
        }
        let first = spans.len();
        for (span, now) in transport.spans(Frame::new(from)..Frame::new(to)) {
            let (start, end) = (span.start.get(), span.end.get());
            if now.roll_frame().is_some() {
                let reached = wanted(now, clip, start..end, spans);
                if reached < end {
                    return (reached, first);
                }
            } else if prepares_for(transport, span.start).roll_frame().is_none() {
                // It stays stopped.
                let last = transport.at(Frame::new(u64::MAX));
                let reached = play(last, span.start)
                    .map_or(to, |rolls| wanted(&rolls, clip, start..to, spans));
                return (reached, first);
            }
        }
        (to, first)
    }
}

impl<F: ClipFloat> ClipWork<F> {
    pub(crate) fn new(parts: WorkParts<F>) -> Self {
        parts.state.memory.store(0, Relaxed);
        parts.state.refused.store(0, Relaxed);
        Self {
            parts,
            rendered: Frame::ZERO,
            spans: Vec::new(),
            window_of_spans: (None, 0),
            first: 0,
            targets: Vec::new(),
            planned: None,
            covered: None,
            next: Next::Now,
            missed: 0,
            is_over: false,
        }
    }

    /// The output frame the node is at.
    fn node(&self) -> Frame {
        Frame::new(self.parts.at.get().saturating_sub(1)).max(self.rendered)
    }

    /// The time until the node runs out of what has been sent.
    fn runs_out(&self) -> Seconds {
        let from = self.node().get();
        let left = self.covered.map_or(0, |end| end.saturating_sub(from));
        Seconds::new(left as f64 / self.parts.rate.get())
    }

    /// Returns whether something has changed that the last plan did not know.
    fn is_changed(&mut self) -> bool {
        let Some(planned) = &self.planned else {
            return true;
        };
        let parts = &mut self.parts;
        !planned.follows(&parts.transport.current())
            || parts.values.peek(|value| value.number) != planned.value
            || parts
                .cues
                .peek_with_generation(|_, generation| generation.get())
                != planned.cues
            || parts.missing.get().get() != self.missed
    }

    /// Takes one step of what the node reads ahead: at most one page read and sent.
    fn fill(&mut self) -> Result<Filled, FeedError> {
        let transport = self.parts.transport.current();
        let node = self.node();
        let now = transport.at(node);
        let stopped = now.roll_frame().is_none();
        let changes = now.change_count();
        self.missed = self.parts.missing.get().get();
        // While the transport rolls the node says where it is.
        let from = match now.playback() {
            Playback::Playing { since, .. } => node.max(since).get(),
            Playback::Stopped { .. } => node.get(),
        };
        // The plan is kept while the transport, the value and the window stay. Stopped with
        // nothing queued, it reads the same from any frame.
        let start = (!stopped || now.next_change().is_some()).then_some(from);
        let aim = Aim {
            transport: &transport,
            rate: self.parts.rate,
            window: self.parts.window,
            kept: self.parts.kept,
        };
        let cues = &mut self.parts.cues;
        let needed = &self.parts.needed;
        let (planned, covered) = (&self.planned, &mut self.covered);
        let (spans, targets) = (&mut self.spans, &mut self.targets);
        let (window_of_spans, first) = (&mut self.window_of_spans, &mut self.first);
        let (number, cue_generation) = self.parts.values.peek(|value| {
            cues.peek_with_generation(|cues, generation| {
                let generation = generation.get();
                let same = planned.as_ref().is_some_and(|planned| {
                    planned.follows(&transport)
                        && planned.value == value.number
                        && planned.stopped == stopped
                });
                if !same {
                    *covered = None;
                }
                // New cues, and a queued change that has come, change the targets and nothing of
                // what is about to sound.
                let aimed = same
                    && planned.as_ref().is_some_and(|planned| {
                        planned.cues == generation && planned.changes == changes
                    });
                let clip = value.clip.as_ref();
                if !aimed {
                    aim.targets(clip, cues, node, targets);
                }
                if !same || window_of_spans.0 != start {
                    let (to, needs) = aim.plan(clip, from, spans);
                    *window_of_spans = (start, to - from);
                    *first = needs;
                }
                if !same && stopped {
                    needed.publish(Some(Needed {
                        transport: Arc::clone(&transport),
                        value: value.number,
                        spans: spans[..*first].into(),
                    }));
                }
                (value.number, generation)
            })
        });
        let to = from.saturating_add(self.window_of_spans.1);
        self.planned = Some(Planned {
            transport,
            stopped,
            changes,
            value: number,
            cues: cue_generation,
        });
        let mut ahead = Wanted::new(&self.spans);
        let mut targets: Vec<_> = self
            .targets
            .iter()
            .map(|spans| Wanted::new(spans))
            .collect();
        let filled = self.parts.feeder.fill(&mut ahead, &mut targets);
        let memory = self.parts.feeder.buffers() * self.parts.page_bytes;
        self.parts.state.memory.store(memory, Relaxed);
        let filled = filled?;
        let refused = targets
            .iter()
            .filter(|target| target.refused.is_some())
            .count();
        self.parts.state.refused.store(refused, Relaxed);
        if filled == Filled::Ready && ahead.refused.is_none() {
            // The last of the window is what a node is past its block by.
            self.covered = Some(to.saturating_sub(BEYOND));
        }
        Ok(filled)
    }

    fn error(&self) -> WorkError {
        let error = match self.parts.feeder.fault() {
            Some(Fault::Source(error)) => error.clone(),
            Some(Fault::EndedEarly { frame }) => WorkError::new(EndedEarly(*frame)),
            Some(fault) => WorkError::new(fault.to_string()),
            None => WorkError::new(FeedError::Faulted),
        };
        match &self.parts.name {
            Some(name) => error.with_name(Arc::clone(name)),
            None => error,
        }
    }

    /// One step, with a retry that was asked for taken first. A failure is returned once, when
    /// it happens.
    fn advance(&mut self) -> Result<(), WorkError> {
        if self.parts.state.take_retry() {
            // A panic of a source is caught by `Reopening`, so this is not refused.
            let _ = self.parts.feeder.retry();
            self.planned = None;
        }
        if self.parts.state.is_failed() {
            self.next = Next::Later;
            return Ok(());
        }
        match self.fill() {
            Ok(Filled::More) => self.next = Next::Now,
            Ok(Filled::Waiting) => self.next = Next::Soon,
            Ok(Filled::Ready) => self.next = Next::Later,
            Err(FeedError::Detached) => self.is_over = true,
            Err(FeedError::Faulted) => {
                let error = self.error();
                self.parts.state.fail(error.clone());
                return Err(error);
            }
        }
        Ok(())
    }

    /// Reads all that a node at `frame` needs, for one that reads for itself: it may block and
    /// allocate. `install` takes in the pages sent.
    pub(crate) fn read_all(&mut self, frame: Frame, mut install: impl FnMut()) {
        self.rendered = frame;
        let mut waited = 0;
        loop {
            if self.advance().is_err() || self.parts.state.is_failed() || self.is_over {
                break;
            }
            install();
            match self.next {
                Next::Now => waited = 0,
                // What was just installed is answered for on the next step.
                Next::Soon if waited < 2 => waited += 1,
                Next::Soon | Next::Later => break,
            }
        }
    }
}

impl<F: ClipFloat> Drop for ClipWork<F> {
    fn drop(&mut self) {
        self.parts.state.end(self.parts.number);
    }
}

impl<F: ClipFloat> BackgroundWork for ClipWork<F> {
    fn due(&mut self, cx: &mut WorkContext<'_>) -> Due {
        self.rendered = cx.rendered();
        if self.is_over {
            return Due::Done;
        }
        if self.parts.state.is_failed() {
            return if self.parts.state.is_retrying() {
                Due::Now {
                    runs_out: Seconds::ZERO,
                }
            } else {
                Due::After {
                    wait: WHILE_STOPPED,
                    runs_out: None,
                }
            };
        }
        if self.next == Next::Now || self.is_changed() {
            return Due::Now {
                runs_out: self.runs_out(),
            };
        }
        let playing = self
            .planned
            .as_ref()
            .is_some_and(|planned| !planned.stopped);
        let wait = match self.next {
            Next::Soon => SOON,
            _ if playing => WHILE_PLAYING,
            _ => WHILE_STOPPED,
        };
        Due::After {
            wait,
            runs_out: playing.then(|| self.runs_out()),
        }
    }

    fn step(&mut self, cx: &mut WorkContext<'_>) -> Result<(), WorkError> {
        self.rendered = cx.rendered();
        self.advance()
    }
}
