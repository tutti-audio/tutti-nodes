//! [`VoiceFeeder`] and [`VoicePages`]: the samples of an instrument's voices read a page at a
//! time, each voice's next frames into its own window.
//!
//! A voice states where it reads at the end of each block, the feeder plans its pages from that,
//! and the pages cross on an `rtrb` ring, their answers on another. The pages, the window and
//! the plan of one voice are `tutti-dsp-paging`'s. What is here is the order the voices are read
//! in, the open files and the files that failed.

use std::fmt;
use std::num::NonZeroUsize;
use std::ops::Range;

use bytemuck::Zeroable;
use rtrb::{Consumer, Producer, PushError, RingBuffer};
use tutti_buffers::SampleFormat;
use tutti_dsp_paging::{
    AnyPage, PagedSample, SampleId, Window, WindowFilling, WindowPlanner, WindowStep, WindowSwap,
};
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

/// What a [`VoiceFeeder`] reads: what a voice states, the frames it reads next, and the files.
///
/// The feeder calls every method off the audio thread. [`open`](Self::open) and
/// [`read`](Self::read) may fail or panic: the sample is then recorded as
/// [faulted](VoiceFeeder::faults) and the others go on.
pub trait VoiceSource {
    /// What a voice states at the end of a block, as plain data. The all-zero value states no
    /// voice.
    type Voice: Pod;
    /// An open file of a sample.
    type File;
    /// What a fault names its file by.
    type Name: Clone + fmt::Debug;
    /// Why a file did not open or read.
    type Error: std::error::Error + 'static;

    /// Takes in what changed about which samples there are, and returns whether anything did.
    fn refresh(&mut self) -> bool {
        false
    }

    /// The time a voice's first page may take, the shortest of the samples there are.
    fn lead(&self) -> Seconds;

    /// The most files kept open.
    fn open_files(&self) -> NonZeroUsize;

    /// The sample `voice` reads; `None` for no voice.
    fn sample(&self, voice: &Self::Voice) -> Option<SampleId>;

    /// How loud `voice` is: of two voices that are as urgent, the louder is read first.
    fn level(&self, voice: &Self::Voice) -> Amplitude;

    /// Adds to `spans` the frames of its sample that `voice` reads in its next `leads` leads, the
    /// ones it reads first before the ones it reads later.
    fn upcoming(&self, voice: &Self::Voice, leads: f64, spans: &mut Vec<Range<Samples>>);

    /// The pages of `sample`; `None` where nothing of it is read from its file, and for a
    /// sample there no longer is.
    fn paged(&self, sample: SampleId) -> Option<PagedSample<'_>>;

    /// What a fault of `sample` names its file by; `None` for a sample there no longer is.
    fn name(&self, sample: SampleId) -> Option<Self::Name>;

    /// Opens the file of `sample`, and returns it with the format of its pages.
    ///
    /// # Errors
    ///
    /// [`Self::Error`], after which no page of the sample is read until
    /// [`VoiceFeeder::retry`].
    fn open(&self, sample: SampleId) -> Result<(Self::File, SampleFormat), Self::Error>;

    /// Writes the frames from `from` into `page`, as many as it has room for, and returns how
    /// many. Fewer than that is a file that ended early.
    ///
    /// # Errors
    ///
    /// As [`open`](Self::open).
    fn read(
        file: &mut Self::File,
        from: Samples,
        page: &mut WindowFilling<'_>,
    ) -> Result<Samples, Self::Error>;
}

/// What one [`VoiceFeeder::fill`] did.
///
/// `within` is about how long it is before some voice reaches a frame that is not loaded, one
/// [lead](VoiceSource::lead) where none lacks a page: what a caller that runs many feeders orders
/// them by.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VoiceFilled {
    /// A page was read. Call again.
    Read {
        /// The time left.
        within: Seconds,
    },
    /// A wanted page has no slot or no buffer until the node answers: a block must render.
    Waiting {
        /// The time left.
        within: Seconds,
    },
    /// Every page wanted has been sent. The node has them from its next block on.
    Ready {
        /// The time left.
        within: Seconds,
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
    /// Everything it wants has been sent, and nothing has changed since.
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
    /// Every page wanted has been sent.
    Nothing,
    /// A page is to be read.
    Page,
    /// A page is to be read once the node answers for a slot.
    Slot,
}

/// Loads the pages of an instrument's voices, off the audio thread. Its other side is the
/// [`VoicePages`] the node reads.
///
/// It starts no thread and never waits: [`fill`](Self::fill) is one bounded step, at most one
/// page read, and it blocks only in the source. Each step reads for the voice that would go
/// short first. A node that is not rendered answers nothing, and then nothing more is read.
///
/// It keeps at most [`open_files`](VoiceSource::open_files) files open, the ones read last, and
/// at most one page for each slot of each window beside a few spares.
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
    faults: Vec<(SampleId, S::Name, Fault<S::Error>)>,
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
    /// The two sides of `voices` voices reading `source`. A voice that reads two samples at once
    /// is two of them.
    ///
    /// It allocates the rings, the windows and the states, and no page.
    #[must_use]
    pub fn new(source: S, voices: usize) -> (Self, VoicePages<S::Voice>) {
        // A slot has one swap unanswered, so neither ring is ever full.
        let room = voices.saturating_mul(Window::SLOTS).max(1);
        let (swaps, to_read) = RingBuffer::new(room);
        let (answering, answers) = RingBuffer::new(room);
        let (writer, states) = seq_slots(voices);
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
        };
        (feeder, pages)
    }

    /// The source read.
    #[must_use]
    pub fn source(&self) -> &S {
        &self.source
    }

    /// The bytes of the page buffers alive now, here and on the node's side.
    #[must_use]
    pub fn page_bytes(&self) -> usize {
        self.pages.saturating_mul(AnyPage::BYTES)
    }

    /// The files open now.
    #[must_use]
    pub fn open_count(&self) -> usize {
        self.open.len()
    }

    /// The files that failed, each by its name, while the sample is there.
    pub fn faults(&self) -> impl Iterator<Item = (&S::Name, &Fault<S::Error>)> {
        self.faults.iter().map(|(_, name, fault)| (name, fault))
    }

    /// Forgets the faults, so that the next steps open those files again.
    ///
    /// # Errors
    ///
    /// [`SourcePanicked`] where a file panicked: its fault stands for good, and the others are
    /// forgotten.
    pub fn retry(&mut self) -> Result<(), SourcePanicked> {
        self.faults
            .retain(|(_, _, fault)| matches!(fault, Fault::Panicked(_)));
        for voice in &mut self.voices {
            voice.done = false;
        }
        if self.faults.is_empty() {
            Ok(())
        } else {
            Err(SourcePanicked)
        }
    }

    /// One step towards having what the voices read next in their windows: at most one page
    /// read and sent.
    ///
    /// Call it again at once while it answers [`VoiceFilled::Read`]. At
    /// [`VoiceFilled::Ready`] come back after a while, a quarter of the lead; at
    /// [`VoiceFilled::Waiting`], after a block's time.
    ///
    /// # Errors
    ///
    /// [`FeedError::Detached`] once the [`VoicePages`] are dropped. A file that fails is no
    /// error of the step: see [`faults`](Self::faults).
    pub fn fill(&mut self) -> Result<VoiceFilled, FeedError> {
        if self.swaps.is_abandoned() {
            return Err(FeedError::Detached);
        }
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
            let within = before(lead, urgent.horizon);
            return Ok(if self.load(urgent) {
                VoiceFilled::Read { within }
            } else {
                VoiceFilled::Waiting { within }
            });
        }
        if let Some(horizon) = waiting {
            return Ok(VoiceFilled::Waiting {
                within: before(lead, horizon),
            });
        }
        if idle && self.voices.iter().all(|v| v.planner.unanswered() == 0) {
            self.drop_spares();
        }
        Ok(VoiceFilled::Ready { within: lead })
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
            .retain(|(sample, _, _)| source.name(*sample).is_some());
        while let Some(gone) = self
            .open
            .iter()
            .position(|open| self.source.paged(open.sample).is_none())
        {
            self.close(gone);
        }
    }

    fn faulted(&self, sample: SampleId) -> bool {
        self.faults.iter().any(|(faulted, _, _)| *faulted == sample)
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
        // A shorter plan would empty slots that the whole plan wants.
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
        let wanted = frames.end.get() - frames.start.get();
        let failed = match Fuse::new().run(|| S::read(file, frames.start, &mut filling)) {
            Fused::Ran(Ok(read)) if read.get() >= wanted => None,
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
            self.faults.push((sample, name, fault));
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

/// The node's side of a [`VoiceFeeder`]: a window for each voice, and what the voices state.
///
/// Nothing here allocates, frees, locks or waits, and no call takes more than a swap for each
/// slot of each window. The pages are freed when this is dropped, which is off the audio thread.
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
}

impl<V: Pod> fmt::Debug for VoicePages<V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VoicePages")
            .field("voices", &self.windows.len())
            .finish_non_exhaustive()
    }
}

impl<V: Pod> VoicePages<V> {
    /// The voices it has windows for.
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
        if let Err(PushError::Full(answer)) = self.answers.push(answer) {
            self.kept = Some(answer);
        }
    }

    /// Whether pages have arrived that [`install`](Self::install) has not taken.
    #[must_use]
    pub fn has_swaps(&self) -> bool {
        !self.swaps.is_empty()
    }

    /// Trades the window of the voice at `voice` for `other`, for a voice that keeps the window
    /// it reads by while it renders: trade before, and again after, so that the pages stay here
    /// when the voice is gone. Nothing for a voice there is not.
    pub fn swap_window(&mut self, voice: usize, other: &mut Box<Window>) {
        if let Some(window) = self.windows.get_mut(voice) {
            core::mem::swap(window, other);
        }
    }

    /// The pages of the voice at `voice`, as it reads them.
    #[must_use]
    pub fn window(&self, voice: usize) -> &Window {
        self.windows.get(voice).map_or(&self.none, |window| window)
    }

    /// States what the voice at `voice` reads, or with `None` that it reads nothing. Only the
    /// latest of a voice counts.
    pub fn state(&mut self, voice: usize, state: Option<V>) {
        let Some(stated) = self.stated.get_mut(voice) else {
            return;
        };
        match state {
            Some(state) => {
                *stated = true;
                self.states.write(voice, state);
            }
            None if *stated => {
                *stated = false;
                self.states.write(voice, V::zeroed());
            }
            None => {}
        }
    }
}
