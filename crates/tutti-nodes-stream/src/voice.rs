//! [`VoiceFeeder`] and [`VoicePages`]: the samples of an instrument's voices read a page at a
//! time, each voice's next frames into its own window.
//!
//! A voice states where it reads at the end of each block, the feeder plans its pages from that,
//! and the pages cross on an `rtrb` ring, their answers on another. The pages, the window and
//! the plan of one voice are `tutti-dsp-paging`'s. What is here is the order the voices are read
//! in, the open files and the files that failed.

mod work;

pub use work::{VoiceReadingHandle, VoiceReadingWork};

use std::borrow::Cow;
use std::fmt;
use std::num::NonZeroUsize;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bytemuck::Zeroable;
use rtrb::{Consumer, Producer, PushError, RingBuffer};
use tutti_buffers::SampleFormat;
use tutti_dsp_paging::{
    AnyPage, PagedSample, SampleId, Window, WindowFilling, WindowPlanner, WindowStep, WindowSwap,
};
use tutti_graph_node::WorkError;
use tutti_rt_panic::{Fuse, Fused};
use tutti_rt_seqlock::{Pod, SeqSlotsReader, SeqSlotsWriter, seq_slots};
use tutti_units::{Amplitude, Frame, Samples, Seconds};

use crate::{Fault, FeedError, SourcePanicked};

/// How many leads ahead of each voice its pages are kept.
const AHEAD: f64 = 2.0;

/// The horizons, in leads, that order the voices: a voice is read before another when a page it
/// lacks is within a shorter one.
const HORIZONS: [f64; 4] = [0.25, 0.5, 1.0, AHEAD];

/// The page buffers kept for the next loads.
const SPARES: usize = 8;

/// What a [`VoiceFeeder`] loads for: what each voice reads, and the files.
///
/// A *voice* is one note sounding. Implement this for an instrument whose samples (recordings of
/// notes) are read from files while the notes play.
///
/// The feeder calls every method off the audio thread. [`open`](Self::open) and
/// [`read`](Self::read) may fail or panic, or a file may end early. The sample is then recorded in
/// [faults](VoiceFeeder::faults), and the others go on.
///
/// # Examples
///
/// A bank of one long sample, and one voice that plays it from the start. The sample's frame `n`
/// has the value `n`:
///
/// ```
/// use std::convert::Infallible;
/// use std::num::NonZeroUsize;
/// use std::ops::Range;
/// use tutti_buffers::{ChannelCount, SampleFormat};
/// use tutti_nodes_stream::tutti_dsp_paging::{AnyPage, PagedSample, SampleId, WindowFilling};
/// use tutti_nodes_stream::tutti_dsp_sample::FrameAccess;
/// use tutti_nodes_stream::{VoiceFeeder, VoiceFillProgress, VoiceSource};
/// use tutti_units::{Amplitude, Samples, Seconds};
///
/// const LENGTH: usize = 100_000;
/// const SAMPLE: SampleId = SampleId { instrument: 0, sample: 0 };
///
/// struct Bank;
///
/// impl VoiceSource for Bank {
///     type Voice = u32; // 0 is no voice, 1 plays the sample
///     type File = ();
///     type Name = &'static str;
///     type Error = Infallible;
///
///     fn lead(&self) -> Seconds {
///         Seconds::new(0.1)
///     }
///     fn open_files(&self) -> NonZeroUsize {
///         NonZeroUsize::MIN
///     }
///     fn sample(&self, voice: &u32) -> Option<SampleId> {
///         (*voice != 0).then_some(SAMPLE)
///     }
///     fn level(&self, _: &u32) -> Amplitude {
///         Amplitude::UNITY
///     }
///     fn upcoming(&self, _: &u32, leads: f64, spans: &mut Vec<Range<Samples>>) {
///         // The voice reads 1000 frames in each lead.
///         spans.push(Samples::new(0)..Samples::new((leads * 1000.0) as usize));
///     }
///     fn paged(&self, sample: SampleId) -> Option<PagedSample<'_>> {
///         let length = Samples::new(LENGTH);
///         let shape = AnyPage::shape(SampleFormat::I16, length, ChannelCount::MONO).ok()?;
///         Some(PagedSample { sample, shape, resident: &[] })
///     }
///     fn name(&self, _: SampleId) -> Option<&'static str> {
///         Some("ramp")
///     }
///     fn name_to_text<'a>(name: &'a &'static str) -> std::borrow::Cow<'a, str> {
///         (*name).into()
///     }
///     fn open(&self, _: SampleId) -> Result<((), SampleFormat), Infallible> {
///         Ok(((), SampleFormat::I16))
///     }
///     fn read(_: &mut (), from: Samples, page: &mut WindowFilling<'_>) -> Result<Samples, Infallible> {
///         let Some(out) = page.plane_mut::<i16>(0) else {
///             return Ok(Samples::ZERO);
///         };
///         for (n, sample) in out.iter_mut().enumerate() {
///             *sample = (from.get() + n) as i16;
///         }
///         Ok(Samples::new(out.len()))
///     }
/// }
///
/// // None of the sample is kept in memory beside the loaded pages.
/// struct Nothing;
///
/// impl FrameAccess for Nothing {
///     type Sample = i16;
///     fn frames(&self) -> Samples {
///         Samples::new(LENGTH)
///     }
///     fn channels(&self) -> ChannelCount {
///         ChannelCount::MONO
///     }
///     fn get(&self, _: usize, _: usize) -> Option<i16> {
///         None
///     }
/// }
///
/// let (mut feeder, mut pages) = VoiceFeeder::new(Bank, 1);
/// // Audio side, at the end of a block: voice 0 is playing.
/// pages.state(0, Some(1));
/// // Loading side: one page at a time, until there is nothing more to read.
/// while matches!(feeder.fill()?, VoiceFillProgress::PageSent { .. }) {}
/// // Audio side, before the next block.
/// pages.install();
/// assert_eq!(pages.window(0).view(SAMPLE, &Nothing).get(0, 500), Some(500));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Leads
///
/// A *lead* is the time a voice's first page may take to load. Each voice has two leads of frames
/// in its own *window*, the 32 pages loaded for it.
pub trait VoiceSource {
    /// What a voice states at the end of a block, as plain data.
    ///
    /// The all-zero value states no voice.
    type Voice: Pod;
    /// An open file of a sample.
    type File;
    /// The name a fault gives its file.
    type Name: Clone + fmt::Debug;
    /// Why a file did not open or read.
    type Error: std::error::Error + 'static;

    /// Takes in a change to which samples exist, and returns `true` if anything changed.
    fn refresh(&mut self) -> bool {
        false
    }

    /// Returns the time a voice's first page may take, the shortest of all the samples.
    fn lead(&self) -> Seconds;

    /// Returns the most files to keep open.
    fn open_files(&self) -> NonZeroUsize;

    /// Returns the sample `voice` reads, or `None` for no voice.
    ///
    /// See the [trait's example](VoiceSource#examples).
    fn sample(&self, voice: &Self::Voice) -> Option<SampleId>;

    /// Returns how loud `voice` is.
    ///
    /// Of two voices that are as urgent, the louder is read first. See the
    /// [trait's example](VoiceSource#examples).
    fn level(&self, voice: &Self::Voice) -> Amplitude;

    /// Adds to `spans` the frames of its sample that `voice` reads in its next `leads` leads.
    ///
    /// Put the frames it reads first before the ones it reads later. See the
    /// [trait's example](VoiceSource#examples).
    fn upcoming(&self, voice: &Self::Voice, leads: f64, spans: &mut Vec<Range<Samples>>);

    /// Returns how `sample` is cut into pages.
    ///
    /// `None` for a sample that is not read from its file, and for one that no longer exists. See
    /// the [trait's example](VoiceSource#examples).
    fn paged(&self, sample: SampleId) -> Option<PagedSample<'_>>;

    /// Returns the name a fault gives the file of `sample`, or `None` for one that no longer
    /// exists.
    ///
    /// See the [trait's example](VoiceSource#examples).
    fn name(&self, sample: SampleId) -> Option<Self::Name>;

    /// Returns `name` as text, which a [`VoiceReadingWork`] names a failed file by.
    fn name_to_text(name: &Self::Name) -> Cow<'_, str>;

    /// Opens the file of `sample`, and returns it with the format of its pages.
    ///
    /// # Errors
    ///
    /// Returns [`Self::Error`]. No page of the sample is then read until [`VoiceFeeder::retry`].
    ///
    /// # Examples
    ///
    /// See the [trait's example](VoiceSource#examples).
    fn open(&self, sample: SampleId) -> Result<(Self::File, SampleFormat), Self::Error>;

    /// Writes the frames from `from` into `page`, and returns how many.
    ///
    /// Write as many as the page has room for. Fewer than that means the file ended early.
    ///
    /// # Errors
    ///
    /// As [`open`](Self::open).
    ///
    /// # Examples
    ///
    /// See the [trait's example](VoiceSource#examples).
    fn read(
        file: &mut Self::File,
        from: Samples,
        page: &mut WindowFilling<'_>,
    ) -> Result<Samples, Self::Error>;
}

/// What one [`VoiceFeeder::fill`] did.
///
/// `time_left` is about how long it is before some voice reaches a frame that is not loaded. If no
/// voice lacks a page it is one [lead](VoiceSource::lead). A program that runs many feeders orders
/// them by it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VoiceFillProgress {
    /// A page was read. Call again.
    PageSent {
        /// The time left.
        time_left: Seconds,
    },
    /// A requested page has no slot or no buffer until the node answers: a block must render.
    WaitingForReader {
        /// The time left.
        time_left: Seconds,
    },
    /// Every requested page has been sent. The node has them from its next block on.
    Complete {
        /// The time left.
        time_left: Seconds,
    },
}

/// A page, or an empty slot, for one voice's window.
#[derive(Debug)]
struct VoiceSwap {
    voice: usize,
    swap: WindowSwap,
}

/// An open file, and the step it was last read in.
struct Open<T> {
    sample: SampleId,
    file: T,
    format: SampleFormat,
    used: u64,
}

/// The feeder's side of one voice.
struct Feed<V> {
    state: V,
    planner: WindowPlanner,
    /// The frames within each of [`HORIZONS`] as the state has them, each worked out when first
    /// asked for.
    spans: [Vec<Range<Samples>>; HORIZONS.len()],
    worked: [bool; HORIZONS.len()],
    /// Every page it asks for has been sent, and nothing has changed since.
    done: bool,
}

/// A voice that lacks a page.
#[derive(Clone, Copy)]
struct Urgent {
    voice: usize,
    sample: SampleId,
    /// The place in [`HORIZONS`] of the shortest that has a page it lacks.
    horizon: usize,
    level: f64,
}

impl Urgent {
    fn before(&self, other: &Self) -> bool {
        self.horizon
            .cmp(&other.horizon)
            .then(other.level.total_cmp(&self.level))
            .is_lt()
    }
}

/// What the plan of one voice says.
#[derive(Clone, Copy, PartialEq)]
enum Lacks {
    /// Every requested page has been sent.
    Nothing,
    /// A page is to be read.
    Page,
    /// A page is to be read once the node answers for a slot.
    Slot,
}

/// A file that failed, and whether its error was taken to be reported.
struct FailedFile<N, E: std::error::Error + 'static> {
    sample: SampleId,
    name: N,
    fault: Arc<Fault<E>>,
    is_reported: bool,
}

/// The loading side of an instrument's samples. Its other side is the [`VoicePages`] the node
/// reads.
///
/// Run it off the audio thread. It starts no thread, and [`fill`](Self::fill) is one bounded step,
/// at most one page read. It never waits for the audio thread and blocks only in the source. It
/// reads first for the voice that would run out of audio first.
///
/// # Examples
///
/// See [`VoiceSource`](VoiceSource#examples).
///
/// # Limits
///
/// It keeps at most [`open_files`](VoiceSource::open_files) files open, the ones read last. It
/// keeps at most one page for each slot of each window, beside a few spares.
///
/// A node that is not rendered answers nothing, and then nothing more is read.
pub struct VoiceFeeder<S: VoiceSource> {
    source: S,
    states: SeqSlotsReader<S::Voice>,
    voices: Box<[Feed<S::Voice>]>,
    swaps: Producer<VoiceSwap>,
    answers: Consumer<VoiceSwap>,
    spares: [Option<Box<AnyPage>>; SPARES],
    /// The page buffers alive, here and on the node's side.
    pages: usize,
    open: Vec<Open<S::File>>,
    faults: Vec<FailedFile<S::Name, S::Error>>,
    /// Set by the pages' side when it sends a state or an answer.
    has_unread_messages: Arc<AtomicBool>,
    steps: u64,
}

impl<S: VoiceSource> fmt::Debug for VoiceFeeder<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VoiceFeeder")
            .field("voices", &self.voices.len())
            .field("pages", &self.pages)
            .field("open", &self.open.len())
            .field("faults", &self.faults.len())
            .finish_non_exhaustive()
    }
}

impl<S: VoiceSource> VoiceFeeder<S> {
    /// Creates the two sides of `voices` voices reading `source`.
    ///
    /// A voice that reads two samples at once counts as two. It allocates the queues, the windows
    /// and the states, and no page.
    ///
    /// # Examples
    ///
    /// See [`VoiceSource`](VoiceSource#examples).
    #[must_use]
    pub fn new(source: S, voices: usize) -> (Self, VoicePages<S::Voice>) {
        // A slot has one swap unanswered, so neither ring is ever full.
        let room = voices.saturating_mul(Window::SLOTS).max(1);
        let (swaps, to_read) = RingBuffer::new(room);
        let (answering, answers) = RingBuffer::new(room);
        let (writer, states) = seq_slots(voices);
        let has_unread_messages = Arc::new(AtomicBool::new(false));
        let feeder = Self {
            source,
            states,
            voices: (0..voices)
                .map(|_| Feed {
                    state: S::Voice::zeroed(),
                    planner: WindowPlanner::new(),
                    spans: Default::default(),
                    worked: [false; HORIZONS.len()],
                    done: false,
                })
                .collect(),
            swaps,
            answers,
            spares: Default::default(),
            pages: 0,
            open: Vec::new(),
            faults: Vec::new(),
            has_unread_messages: Arc::clone(&has_unread_messages),
            steps: 0,
        };
        let pages = VoicePages {
            states: writer,
            stated: vec![false; voices].into(),
            windows: (0..voices).map(|_| Box::default()).collect(),
            none: Window::new(),
            swaps: to_read,
            answers: answering,
            kept: None,
            has_unread_messages,
            wake_requested: false,
        };
        (feeder, pages)
    }

    /// Returns the source.
    #[must_use]
    pub fn source(&self) -> &S {
        &self.source
    }

    /// Returns the bytes of the page buffers alive now, on both sides.
    #[must_use]
    pub fn page_bytes(&self) -> usize {
        self.pages.saturating_mul(AnyPage::BYTES)
    }

    /// Returns the number of files open now.
    #[must_use]
    pub fn open_count(&self) -> usize {
        self.open.len()
    }

    /// Returns the files that failed, each with its name, for samples that still exist.
    pub fn faults(&self) -> impl Iterator<Item = (&S::Name, &Fault<S::Error>)> {
        let faults = self.faults.iter();
        faults.map(|failed| (&failed.name, &*failed.fault))
    }

    /// Returns the error of a file that has failed and that was not returned before, with the
    /// file's name, or `None` if there is none.
    ///
    /// Use it to report failures where you call [`fill`](Self::fill) yourself, as a node that
    /// renders offline does: each failure is returned once. A
    /// [`VoiceReadingWork`] calls it for you. After a [`retry`](Self::retry), a file that fails
    /// again is returned again. [`faults`](Self::faults) lists all that failed.
    pub fn take_unreported_fault(&mut self) -> Option<WorkError>
    where
        S::Error: Send + Sync,
    {
        let failed = self.faults.iter_mut().find(|failed| !failed.is_reported)?;
        failed.is_reported = true;
        let error = WorkError::from_shared(failed.fault.clone());
        Some(error.with_name(&*S::name_to_text(&failed.name)))
    }

    /// Returns whether the [`VoicePages`] have sent a state or an answer since the last
    /// [`fill`](Self::fill): a step then has something new to work from.
    fn has_unread_messages(&self) -> bool {
        self.has_unread_messages.load(Ordering::Acquire)
    }

    /// Forgets the faults, so that the next steps open those files again.
    ///
    /// # Errors
    ///
    /// Returns [`SourcePanicked`] if a file panicked. That fault is kept for good, and the others
    /// are forgotten.
    pub fn retry(&mut self) -> Result<(), SourcePanicked> {
        self.faults
            .retain(|failed| matches!(*failed.fault, Fault::Panicked(_)));
        for voice in &mut self.voices {
            voice.done = false;
        }
        if self.faults.is_empty() {
            Ok(())
        } else {
            Err(SourcePanicked)
        }
    }

    /// Loads one step of what the voices read next: at most one page read and sent.
    ///
    /// Call it again at once while it returns [`VoiceFillProgress::PageSent`]. After [`VoiceFillProgress::Complete`],
    /// come back after a while, a quarter of the lead. After [`VoiceFillProgress::WaitingForReader`], after a
    /// block's time.
    ///
    /// # Errors
    ///
    /// Returns [`FeedError::ReaderDropped`] once the [`VoicePages`] are dropped. A file that fails is
    /// not an error of the step: see [`faults`](Self::faults).
    ///
    /// # Examples
    ///
    /// See [`VoiceSource`](VoiceSource#examples).
    pub fn fill(&mut self) -> Result<VoiceFillProgress, FeedError> {
        if self.swaps.is_abandoned() {
            return Err(FeedError::ReaderDropped);
        }
        // Before the states and answers are taken: what is sent from here on counts anew.
        self.has_unread_messages.swap(false, Ordering::AcqRel);
        self.steps = self.steps.wrapping_add(1);
        self.answered();
        self.take_states();
        let lead = self.source.lead();
        let mut first: Option<Urgent> = None;
        let mut waiting: Option<usize> = None;
        let mut idle = true;
        for index in 0..self.voices.len() {
            let sample = self.source.sample(&self.voices[index].state);
            idle &= sample.is_none();
            if self.voices[index].done {
                continue;
            }
            // Nothing more is sent of a file that failed; what was sent stays.
            if sample.is_some_and(|sample| self.faulted(sample)) {
                continue;
            }
            let lacks = self.lacks(index, sample, HORIZONS.len() - 1);
            let (Some(sample), Lacks::Page | Lacks::Slot) = (sample, lacks) else {
                self.voices[index].done = lacks == Lacks::Nothing;
                continue;
            };
            let horizon = (0..HORIZONS.len() - 1)
                .find(|&h| self.lacks(index, Some(sample), h) != Lacks::Nothing)
                .unwrap_or(HORIZONS.len() - 1);
            if lacks == Lacks::Slot {
                waiting = Some(waiting.map_or(horizon, |w| w.min(horizon)));
                continue;
            }
            let urgent = Urgent {
                voice: index,
                sample,
                horizon,
                level: self.source.level(&self.voices[index].state).get(),
            };
            if first.is_none_or(|first| urgent.before(&first)) {
                first = Some(urgent);
            }
        }
        if let Some(urgent) = first {
            let time_left = before(lead, urgent.horizon);
            return Ok(if self.load(urgent) {
                VoiceFillProgress::PageSent { time_left }
            } else {
                VoiceFillProgress::WaitingForReader { time_left }
            });
        }
        if let Some(horizon) = waiting {
            return Ok(VoiceFillProgress::WaitingForReader {
                time_left: before(lead, horizon),
            });
        }
        if idle && self.voices.iter().all(|v| v.planner.unanswered() == 0) {
            self.drop_spares();
        }
        Ok(VoiceFillProgress::Complete { time_left: lead })
    }

    /// Takes the node's answers, and the pages they bring back.
    fn answered(&mut self) {
        // At most what is there now: the node may answer while this runs.
        for _ in 0..self.answers.slots() {
            let Ok(VoiceSwap { voice, swap }) = self.answers.pop() else {
                break;
            };
            let Some(voice) = self.voices.get_mut(voice) else {
                continue;
            };
            voice.done = false;
            // An answer to no swap of this planner is not one: the rings are this pair's.
            if let Ok(Some(page)) = voice.planner.answered(swap) {
                self.keep(page);
            }
        }
    }

    /// Takes what the voices have stated, and lets go of what a sample that is gone left.
    fn take_states(&mut self) {
        let voices = &mut self.voices;
        self.states.drain(|voice, state, _| {
            if let Some(voice) = voices.get_mut(voice) {
                voice.state = state;
                voice.worked = [false; HORIZONS.len()];
                voice.done = false;
            }
        });
        if !self.source.refresh() {
            return;
        }
        for voice in &mut self.voices {
            voice.worked = [false; HORIZONS.len()];
            voice.done = false;
        }
        let source = &self.source;
        self.faults
            .retain(|failed| source.name(failed.sample).is_some());
        while let Some(gone) = self
            .open
            .iter()
            .position(|open| self.source.paged(open.sample).is_none())
        {
            self.close(gone);
        }
    }

    fn faulted(&self, sample: SampleId) -> bool {
        self.faults.iter().any(|failed| failed.sample == sample)
    }

    /// Plans the voice at `index` up to the horizon `to`, the shorter horizons' frames first. A
    /// plan up to the last also sends the slots to be emptied.
    fn lacks(&mut self, index: usize, sample: Option<SampleId>, to: usize) -> Lacks {
        let feed = &mut self.voices[index];
        let paged = sample.and_then(|sample| self.source.paged(sample));
        for horizon in 0..=to {
            if !feed.worked[horizon] {
                feed.spans[horizon].clear();
                if paged.is_some() {
                    self.source
                        .upcoming(&feed.state, HORIZONS[horizon], &mut feed.spans[horizon]);
                }
                feed.worked[horizon] = true;
            }
        }
        // A shorter plan would empty slots that the whole plan uses.
        let whole = to == HORIZONS.len() - 1;
        for _ in 0..=Window::SLOTS {
            let mut plan = feed.planner.plan();
            if let Some(paged) = &paged {
                for spans in &feed.spans[..=to] {
                    // Past the slots a voice has, it reads ahead less far.
                    let _ = plan.want(paged, spans);
                }
            }
            match plan.step() {
                WindowStep::Load(_) => return Lacks::Page,
                WindowStep::Waiting => return Lacks::Slot,
                WindowStep::Empty(emptying) if whole => {
                    let swap = emptying.send();
                    // The ring has room for a swap a slot, and a slot has at most one.
                    let _ = self.swaps.push(VoiceSwap { voice: index, swap });
                }
                WindowStep::Empty(_) | WindowStep::Sent => break,
            }
        }
        Lacks::Nothing
    }

    /// Reads and sends the first page `urgent` lacks. `false` where there is no buffer for it.
    fn load(&mut self, urgent: Urgent) -> bool {
        let Urgent {
            voice: index,
            sample,
            ..
        } = urgent;
        let Some(at) = self.opened(sample) else {
            return true;
        };
        let Some(page) = self.page(self.open[at].format) else {
            return false;
        };
        let feed = &mut self.voices[index];
        let Some(paged) = self.source.paged(sample) else {
            self.keep(page);
            return true;
        };
        let mut plan = feed.planner.plan();
        for spans in &feed.spans {
            let _ = plan.want(&paged, spans);
        }
        let WindowStep::Load(loading) = plan.step() else {
            self.keep(page);
            return true;
        };
        let frames = loading.frames();
        let mut filling = match loading.fill(page) {
            Ok(filling) => filling,
            // A format of which no page has this shape, which the sample's own has.
            Err(page) => {
                self.keep(page);
                return false;
            }
        };
        let file = &mut self.open[at].file;
        let requested_frames = frames.end.get() - frames.start.get();
        let failed = match Fuse::new().run(|| S::read(file, frames.start, &mut filling)) {
            Fused::Ran(Ok(read)) if read.get() >= requested_frames => None,
            // What was read is sent.
            Fused::Ran(Ok(read)) => {
                filling.truncate(read);
                Some(Fault::EndedEarly {
                    frame: Frame::new((frames.start.get() + read.get()) as u64),
                })
            }
            Fused::Ran(Err(error)) => Some(Fault::Source(error)),
            Fused::Panicked(payload) | Fused::AlsoPanicked(payload) => {
                Some(Fault::Panicked(payload.message().into()))
            }
            // A fuse of its own has not blown.
            Fused::Skipped => None,
        };
        if matches!(failed, Some(Fault::Source(_) | Fault::Panicked(_))) {
            let page = filling.cancel();
            self.keep(page);
        } else {
            let swap = filling.send();
            let _ = self.swaps.push(VoiceSwap { voice: index, swap });
        }
        if let Some(fault) = failed {
            self.fail(sample, fault);
        }
        true
    }

    /// The place in `open` of the file of `sample`, opened if it is not; `None` where it did not
    /// open, which is then its fault.
    fn opened(&mut self, sample: SampleId) -> Option<usize> {
        let used = self.steps;
        if let Some(at) = self.open.iter().position(|open| open.sample == sample) {
            self.open[at].used = used;
            return Some(at);
        }
        let limit = self.source.open_files().get();
        while self.open.len() >= limit {
            let oldest = self
                .open
                .iter()
                .enumerate()
                .min_by_key(|(_, open)| open.used)
                .map(|(at, _)| at)?;
            self.close(oldest);
        }
        let fault = match Fuse::new().run(|| self.source.open(sample)) {
            Fused::Ran(Ok((file, format))) => {
                self.open.push(Open {
                    sample,
                    file,
                    format,
                    used,
                });
                return Some(self.open.len() - 1);
            }
            Fused::Ran(Err(error)) => Fault::Source(error),
            Fused::Panicked(payload) | Fused::AlsoPanicked(payload) => {
                Fault::Panicked(payload.message().into())
            }
            Fused::Skipped => return None,
        };
        self.fail(sample, fault);
        None
    }

    /// Records the fault of `sample` and closes its file.
    fn fail(&mut self, sample: SampleId, fault: Fault<S::Error>) {
        if let Some(at) = self.open.iter().position(|open| open.sample == sample) {
            self.close(at);
        }
        if let Some(name) = self.source.name(sample) {
            self.faults.push(FailedFile {
                sample,
                name,
                fault: Arc::new(fault),
                is_reported: false,
            });
        }
    }

    fn close(&mut self, at: usize) {
        let open = self.open.swap_remove(at);
        // A file that panicked may panic again as it is dropped.
        let _ = Fuse::new().run(move || drop(open));
    }

    /// A page buffer of `format`: a spare, or a new one.
    fn page(&mut self, format: SampleFormat) -> Option<Box<AnyPage>> {
        let spare =
            |spare: &mut Option<Box<AnyPage>>| spare.take_if(|page| page.format() == format);
        if let Some(page) = self.spares.iter_mut().find_map(spare) {
            return Some(page);
        }
        // Spares of other formats are of no use to this load.
        self.drop_spares();
        let page = AnyPage::new(format)?;
        self.pages += 1;
        Some(page)
    }

    /// Keeps a buffer as a spare, or frees it where there are enough.
    fn keep(&mut self, page: Box<AnyPage>) {
        match self.spares.iter_mut().find(|spare| spare.is_none()) {
            Some(spare) => *spare = Some(page),
            None => self.pages -= 1,
        }
    }

    fn drop_spares(&mut self) {
        for spare in &mut self.spares {
            self.pages -= usize::from(spare.take().is_some());
        }
    }
}

/// The time a voice has at least when the shortest horizon with a page it lacks is `horizon`:
/// the horizon before.
fn before(lead: Seconds, horizon: usize) -> Seconds {
    match horizon.checked_sub(1) {
        Some(before) => Seconds::new(lead.get() * HORIZONS[before]),
        None => Seconds::ZERO,
    }
}

/// The node's side of a [`VoiceFeeder`]: a window of loaded pages for each voice.
///
/// Nothing here allocates, frees, locks or waits, and no call swaps more than one page for each
/// slot of each window. The pages are freed when this is dropped, which must be off the audio
/// thread.
///
/// In each block, call [`install`](Self::install) before you render the voices. At the end of the
/// block, call [`state`](Self::state) with what each voice reads now.
///
/// # Examples
///
/// See [`VoiceSource`](VoiceSource#examples).
pub struct VoicePages<V: Pod> {
    states: SeqSlotsWriter<V>,
    /// The voices last stated as reading.
    stated: Box<[bool]>,
    windows: Box<[Box<Window>]>,
    /// The window of a voice past the last.
    none: Window,
    swaps: Consumer<VoiceSwap>,
    answers: Producer<VoiceSwap>,
    /// An answer the ring had no room for, which a swap a slot sees to it never happens.
    kept: Option<VoiceSwap>,
    /// Shared with the feeder: whether something was sent since its last step began.
    has_unread_messages: Arc<AtomicBool>,
    /// Whether something was sent since the last [`take_wake_request`](Self::take_wake_request).
    wake_requested: bool,
}

impl<V: Pod> fmt::Debug for VoicePages<V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VoicePages")
            .field("voices", &self.windows.len())
            .finish_non_exhaustive()
    }
}

impl<V: Pod> VoicePages<V> {
    /// Returns the number of voices it has windows for.
    #[must_use]
    pub fn voices(&self) -> usize {
        self.windows.len()
    }

    /// Puts the pages that have arrived into their windows, and sends back what they replace.
    pub fn install(&mut self) {
        if let Some(answer) = self.kept.take() {
            self.answer(answer);
        }
        // At most what is there now: the feeder may send while this runs.
        for _ in 0..self.swaps.slots() {
            if self.kept.is_some() {
                break;
            }
            let Ok(VoiceSwap { voice, swap }) = self.swaps.pop() else {
                break;
            };
            let swap = match self.windows.get_mut(voice) {
                Some(window) => window.install(swap),
                None => swap,
            };
            self.answer(VoiceSwap { voice, swap });
        }
    }

    fn answer(&mut self, answer: VoiceSwap) {
        match self.answers.push(answer) {
            Ok(()) => self.send(),
            Err(PushError::Full(answer)) => self.kept = Some(answer),
        }
    }

    /// Marks that the feeder has something to take.
    fn send(&mut self) {
        self.wake_requested = true;
        self.has_unread_messages.store(true, Ordering::Release);
    }

    /// Returns whether a state or an answer was sent to the feeder since the last call.
    ///
    /// Call it once a block, and wake the thread that runs [`VoiceFeeder::fill`] when it says
    /// `true`. It does not allocate or wait. A [`VoiceReadingWork`] then has a step to take.
    ///
    /// ```
    /// # use std::num::NonZeroUsize;
    /// # use std::ops::Range;
    /// # use tutti_buffers::SampleFormat;
    /// # use tutti_nodes_stream::tutti_dsp_paging::{PagedSample, SampleId, WindowFilling};
    /// # use tutti_nodes_stream::{VoiceFeeder, VoiceSource};
    /// # use tutti_units::{Amplitude, Samples, Seconds};
    /// # struct NoFiles;
    /// # impl VoiceSource for NoFiles {
    /// #     type Voice = u64;
    /// #     type File = ();
    /// #     type Name = ();
    /// #     type Error = std::io::Error;
    /// #     fn lead(&self) -> Seconds { Seconds::new(1.0) }
    /// #     fn open_files(&self) -> NonZeroUsize { NonZeroUsize::MIN }
    /// #     fn sample(&self, _: &u64) -> Option<SampleId> { None }
    /// #     fn level(&self, _: &u64) -> Amplitude { Amplitude::UNITY }
    /// #     fn upcoming(&self, _: &u64, _: f64, _: &mut Vec<Range<Samples>>) {}
    /// #     fn paged(&self, _: SampleId) -> Option<PagedSample<'_>> { None }
    /// #     fn name(&self, _: SampleId) -> Option<()> { None }
    /// #     fn name_to_text(_: &()) -> std::borrow::Cow<'_, str> { "".into() }
    /// #     fn open(&self, _: SampleId) -> Result<((), SampleFormat), std::io::Error> {
    /// #         Err(std::io::ErrorKind::NotFound.into())
    /// #     }
    /// #     fn read(
    /// #         _: &mut (),
    /// #         _: Samples,
    /// #         _: &mut WindowFilling<'_>,
    /// #     ) -> Result<Samples, std::io::Error> {
    /// #         Ok(Samples::ZERO)
    /// #     }
    /// # }
    /// let (_feeder, mut pages) = VoiceFeeder::new(NoFiles, 4);
    /// assert!(!pages.take_wake_request());
    /// pages.state(0, Some(7));
    /// assert!(pages.take_wake_request());
    /// assert!(!pages.take_wake_request());
    /// ```
    #[must_use]
    pub fn take_wake_request(&mut self) -> bool {
        core::mem::take(&mut self.wake_requested)
    }

    /// Returns `true` if pages have arrived that [`install`](Self::install) has not taken.
    #[must_use]
    pub fn has_swaps(&self) -> bool {
        !self.swaps.is_empty()
    }

    /// Trades the window of the voice at `voice` for `other`.
    ///
    /// Use it for a voice that keeps the window it reads by while it renders. Trade before the
    /// render and again after, so that the pages stay here when the voice is gone. It does nothing
    /// for a voice that does not exist.
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_nodes_stream::VoicePages;
    /// use tutti_nodes_stream::tutti_dsp_paging::Window;
    ///
    /// /// Renders voice 0 with its window in hand.
    /// fn render(pages: &mut VoicePages<u32>, mine: &mut Box<Window>) {
    ///     pages.swap_window(0, mine);
    ///     // ... render from `mine` ...
    ///     pages.swap_window(0, mine);
    /// }
    /// ```
    pub fn swap_window(&mut self, voice: usize, other: &mut Box<Window>) {
        if let Some(window) = self.windows.get_mut(voice) {
            core::mem::swap(window, other);
        }
    }

    /// Returns the loaded pages of the voice at `voice`, as it reads them.
    ///
    /// A voice that does not exist has an empty window. See [`VoiceSource`](VoiceSource#examples).
    #[must_use]
    pub fn window(&self, voice: usize) -> &Window {
        self.windows.get(voice).map_or(&self.none, |window| window)
    }

    /// Tells the loader what the voice at `voice` reads, or with `None` that it reads nothing.
    ///
    /// Only the latest value of a voice counts. A voice that does not exist is ignored. See
    /// [`VoiceSource`](VoiceSource#examples).
    pub fn state(&mut self, voice: usize, state: Option<V>) {
        let Some(stated) = self.stated.get_mut(voice) else {
            return;
        };
        match state {
            Some(state) => {
                *stated = true;
                self.states.write(voice, state);
                self.send();
            }
            None if *stated => {
                *stated = false;
                self.states.write(voice, V::zeroed());
                self.send();
            }
            None => {}
        }
    }
}
