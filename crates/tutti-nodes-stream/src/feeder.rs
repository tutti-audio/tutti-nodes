//! [`Feeder`] and [`Pages`]: a source too long to keep in memory, read a page at a time into
//! the slots an audio thread reads.
//!
//! The pages, the slots and the choice of what to load are `tutti-dsp-paging`'s. This is the
//! source read into them, and the two `rtrb` rings the swaps and their answers cross threads on.

use std::fmt;
use std::num::NonZeroUsize;
use std::ops::Range;

use rtrb::{Consumer, Producer, PushError, RingBuffer};
use tutti_buffers::{ChannelCount, Float, InterleavedMut, SignalSpec};
use tutti_dsp_paging::{
    Loading, Page, PageShape, Planner, Refused, ShapeError, Slots, Step, Swap, paging,
};
use tutti_rt_panic::{Fuse, Fused};
use tutti_units::{Frame, Samples};

use crate::ClipSource;

/// The page buffers beyond one a slot that may be alive, so that a page can be loaded while the
/// one it replaces is still in its slot.
const SPARE: usize = 2;

/// Stored frames of a source that are wanted, in the order they are needed, and whether there
/// were slots for them.
#[derive(Clone, Debug, Default)]
pub struct Wanted<'a> {
    /// The spans, the most urgent first.
    pub spans: &'a [Range<Samples>],
    /// Set by [`Feeder::fill`]: the first frame left out for want of a slot.
    pub refused: Option<Refused>,
}

impl<'a> Wanted<'a> {
    /// `spans`, not yet refused.
    #[must_use]
    pub fn new(spans: &'a [Range<Samples>]) -> Self {
        Self {
            spans,
            refused: None,
        }
    }
}

/// What one [`Feeder::fill`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filled {
    /// A swap was sent: a page read from the source, or a slot to empty. Call again.
    More,
    /// A wanted page has no slot or no buffer until the reading side answers: it must drain.
    Waiting,
    /// Every wanted page has been sent. The reading side has them once it has drained.
    Ready,
}

/// Why [`Feeder::fill`] did nothing more.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FeedError {
    /// The [`Pages`] were dropped: nothing reads what would be sent.
    #[error("the reading side of the pages was dropped")]
    Detached,
    /// The source failed; [`Feeder::fault`] says how.
    #[error("the source of the pages failed")]
    Faulted,
}

/// How a source failed. It stands until [`Feeder::retry`].
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Fault<E: std::error::Error + 'static> {
    /// A seek or a read failed.
    #[error("the source failed")]
    Source(#[source] E),
    /// The source gave fewer frames than the length it states.
    #[error("the source ended at frame {}, before the length it states", .frame.get())]
    EndedEarly {
        /// The first frame it did not give.
        frame: Frame,
    },
    /// The source panicked, with this message.
    #[error("the source panicked: {0}")]
    Panicked(Box<str>),
}

/// The refusal of a [`Feeder::retry`] after a panic, which leaves the source's state unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the source panicked, so it is not read again")]
pub struct SourcePanicked;

/// The loading side of a paged source, off the audio thread: it reads the pages that are wanted
/// and sends them to its [`Pages`].
///
/// It starts no thread and never waits: [`fill`](Self::fill) is one bounded step, at most one
/// page read, and it blocks only in the source. A read that fails or panics faults the feeder:
/// the frames before the failure are sent, and every later step reports it until
/// [`retry`](Self::retry).
pub struct Feeder<F: Float, T: ClipSource<F>> {
    source: T,
    spec: SignalSpec,
    shape: PageShape,
    planner: Planner<F>,
    swaps: Producer<Swap<F>>,
    answers: Consumer<Swap<F>>,
    /// Buffers back from the reading side.
    spare: [Option<Box<Page<F>>>; SPARE],
    /// The buffers alive, here and on the reading side.
    buffers: usize,
    /// One page of the source's frames, interleaved; empty until the first load.
    read: Box<[F]>,
    fuse: Fuse,
    fault: Option<Fault<T::Error>>,
    /// Set by a fault: the source's position is not to be trusted.
    seek: bool,
}

impl<F: Float, T: ClipSource<F>> fmt::Debug for Feeder<F, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Feeder")
            .field("spec", &self.spec)
            .field("shape", &self.shape)
            .field("buffers", &self.buffers)
            .finish_non_exhaustive()
    }
}

impl<F: Float, T: ClipSource<F>> Feeder<F, T> {
    /// The two sides of `source` paged: pages of `page` frames, a power of two, with `ahead`
    /// slots for what is about to sound and `pinned` for what is to stay loaded.
    ///
    /// It allocates the rings and the slots. The page [`fill`](Self::fill) reads the source into is
    /// made at the first load and kept, and page buffers are made as pages are first wanted, so
    /// a feeder that has had nothing to load keeps no audio.
    ///
    /// # Errors
    ///
    /// [`ShapeError`]: a page that is not a power of two, a source of no channels, or one too
    /// long for pages of this size.
    pub fn new(
        source: T,
        page: NonZeroUsize,
        ahead: NonZeroUsize,
        pinned: usize,
    ) -> Result<(Self, Pages<F>), ShapeError> {
        let spec = source.spec();
        let channels = spec.channels.channels();
        let shape = PageShape::new(source.frames(), channels, page)?;
        let (planner, slots) = paging::<F>(shape, ahead, pinned);
        let count = planner.slots();
        // A slot has one swap unanswered, so neither ring is ever full.
        let (swaps, to_read) = RingBuffer::new(count.max(1));
        let (answering, answers) = RingBuffer::new(count.max(1));
        let feeder = Self {
            source,
            spec,
            shape,
            planner,
            swaps,
            answers,
            spare: [None, None],
            buffers: 0,
            read: Box::default(),
            fuse: Fuse::new(),
            fault: None,
            seek: false,
        };
        let pages = Pages {
            slots,
            swaps: to_read,
            answers: answering,
            kept: None,
        };
        Ok((feeder, pages))
    }

    /// The source's channels and rate.
    #[must_use]
    pub fn spec(&self) -> SignalSpec {
        self.spec
    }

    /// The source's length.
    #[must_use]
    pub fn frames(&self) -> Samples {
        self.shape.frames()
    }

    /// The page buffers alive now, here and on the reading side: at most one a slot and two
    /// more, and none once nothing is wanted and the reading side has answered.
    #[must_use]
    pub fn buffers(&self) -> usize {
        self.buffers
    }

    /// Whether every page with a frame of `frames` has been sent to the [`Pages`], which have it
    /// once they have [drained](Pages::drain) it: [`Planner::sent`]. A page on its way out is not
    /// sent, nor is one the source gave only part of. An empty range is sent, and frames past the
    /// source's end do not count.
    #[must_use]
    pub fn sent(&self, frames: Range<Samples>) -> bool {
        self.planner.sent(frames)
    }

    /// How the source failed, while it stands.
    #[must_use]
    pub fn fault(&self) -> Option<&Fault<T::Error>> {
        self.fault.as_ref()
    }

    /// Clears a fault, so that the next [`fill`](Self::fill) reads again.
    ///
    /// # Errors
    ///
    /// [`SourcePanicked`] after a panic, which stands for good.
    pub fn retry(&mut self) -> Result<(), SourcePanicked> {
        if matches!(self.fault, Some(Fault::Panicked(_))) {
            return Err(SourcePanicked);
        }
        self.fault = None;
        Ok(())
    }

    /// Takes one step towards having what is wanted in the slots: `ahead` out of the slots for
    /// what is about to sound, then each of `targets`, all of it or none, out of the pinned
    /// ones. Each is marked where the slots ran out.
    ///
    /// The frames are the source's stored frames, and what lies past its end is left out. With
    /// nothing wanted, the slots are emptied.
    ///
    /// # Errors
    ///
    /// [`FeedError::Detached`] once the [`Pages`] are dropped, and [`FeedError::Faulted`] on the
    /// step that meets a fault and on every one after it.
    pub fn fill(
        &mut self,
        ahead: &mut Wanted<'_>,
        targets: &mut [Wanted<'_>],
    ) -> Result<Filled, FeedError> {
        if self.swaps.is_abandoned() {
            return Err(FeedError::Detached);
        }
        self.collect();
        if self.fault.is_some() {
            return Err(FeedError::Faulted);
        }
        let nothing = ahead.spans.is_empty() && targets.iter().all(|t| t.spans.is_empty());
        let buffers = self.planner.slots() + SPARE;
        let mut plan = self.planner.plan();
        ahead.refused = plan.ahead(ahead.spans).err();
        for target in targets {
            target.refused = plan.target(target.spans).err();
        }
        let swap = match plan.step() {
            Step::Load(loading) => {
                if self.spare.iter().all(Option::is_none) && self.buffers >= buffers {
                    return Ok(Filled::Waiting);
                }
                if self.read.is_empty() {
                    let frames = self
                        .shape
                        .page_frames()
                        .get()
                        .min(self.shape.frames().get());
                    let len = self
                        .spec
                        .channels
                        .channels()
                        .interleaved_len(Samples::new(frames));
                    self.read = vec![F::ZERO; len].into_boxed_slice();
                }
                let (got, fault) = read_page(
                    &mut self.source,
                    &self.fuse,
                    &mut self.read,
                    self.spec.channels.channels(),
                    loading.frames(),
                    self.seek,
                );
                self.seek = fault.is_some();
                self.fault = fault;
                if got == 0 {
                    return Err(FeedError::Faulted);
                }
                let spare = self.spare.iter_mut().find_map(Option::take);
                let page = spare.unwrap_or_else(|| {
                    self.buffers += 1;
                    Page::new(self.shape)
                });
                match send(
                    loading,
                    page,
                    &self.read,
                    self.spec.channels.channels(),
                    got,
                ) {
                    Ok(swap) => swap,
                    // A page of another shape, which a feeder's own buffers are not.
                    Err(page) => {
                        self.keep(page);
                        return Ok(Filled::Waiting);
                    }
                }
            }
            Step::Empty(emptying) => emptying.send(),
            Step::Waiting => return Ok(Filled::Waiting),
            Step::Sent => {
                if nothing && self.planner.unanswered() == 0 {
                    for spare in &mut self.spare {
                        self.buffers -= usize::from(spare.take().is_some());
                    }
                }
                return Ok(Filled::Ready);
            }
        };
        // The ring has room for a swap a slot, and a slot has at most one unanswered.
        let _ = self.swaps.push(swap);
        if self.fault.is_some() {
            return Err(FeedError::Faulted);
        }
        Ok(Filled::More)
    }

    /// Takes the reading side's answers, and the buffers they bring back.
    fn collect(&mut self) {
        while let Ok(answer) = self.answers.pop() {
            // An answer to no swap of this planner is not one: the rings are this pair's.
            if let Ok(Some(page)) = self.planner.answered(answer) {
                self.keep(page);
            }
        }
    }

    /// Keeps a buffer as a spare, or frees it where there are enough.
    fn keep(&mut self, page: Box<Page<F>>) {
        match self.spare.iter_mut().find(|spare| spare.is_none()) {
            Some(spare) => *spare = Some(page),
            None => self.buffers -= 1,
        }
    }
}

/// Reads the frames `span` of `source` into `into`, interleaved, and returns how many there are
/// and why there are fewer than asked.
fn read_page<F: Float, T: ClipSource<F>>(
    source: &mut T,
    fuse: &Fuse,
    into: &mut [F],
    channels: ChannelCount,
    span: Range<Samples>,
    seek: bool,
) -> (usize, Option<Fault<T::Error>>) {
    let start = Frame::new(span.start.get() as u64);
    let wanted = span.end.get() - span.start.get();
    let ran = fuse.run(|| {
        if (seek || source.position() != start)
            && let Err(error) = source.seek(start)
        {
            return (0, Some(Fault::Source(error)));
        }
        let len = channels.interleaved_len(Samples::new(wanted));
        let Ok(out) = InterleavedMut::new(&mut into[..len], channels) else {
            // A page of whole frames is whole frames of the buffer.
            return (0, None);
        };
        match source.read(out) {
            Ok(read) if read.get() >= wanted => (wanted, None),
            Ok(read) => (
                read.get(),
                Some(Fault::EndedEarly {
                    frame: start + read,
                }),
            ),
            Err(error) => {
                // At most the frames asked for.
                let read = source.position().get().saturating_sub(start.get()) as usize;
                (read.min(wanted), Some(Fault::Source(error)))
            }
        }
    });
    match ran {
        Fused::Ran(result) => result,
        Fused::Panicked(payload) | Fused::AlsoPanicked(payload) => {
            (0, Some(Fault::Panicked(payload.message().into())))
        }
        // The fault of the panic that blew the fuse stands, and is not retried.
        Fused::Skipped => (0, None),
    }
}

/// Puts the first `got` frames of `read` into `page` and makes the swap that installs it.
fn send<F: Float>(
    loading: Loading<'_, F>,
    page: Box<Page<F>>,
    read: &[F],
    channels: ChannelCount,
    got: usize,
) -> Result<Swap<F>, Box<Page<F>>> {
    let mut filling = loading.fill(page)?;
    let width = channels.count();
    for c in 0..width {
        if let Some(plane) = filling.plane_mut(c) {
            for (frame, sample) in plane.iter_mut().take(got).enumerate() {
                *sample = read[frame * width + c];
            }
        }
    }
    filling.truncate(Samples::new(got));
    Ok(filling.send())
}

/// The reading side of a paged source: the slots an audio thread reads, and its ends of the
/// rings.
///
/// Nothing here allocates, frees, locks or waits, and no call takes more than a swap for each
/// slot. The page buffers are freed when this is dropped, which is off the audio thread.
#[derive(Debug)]
pub struct Pages<F: Float> {
    slots: Slots<F>,
    swaps: Consumer<Swap<F>>,
    answers: Producer<Swap<F>>,
    /// An answer the ring had no room for, so that its buffer is not freed here.
    kept: Option<Swap<F>>,
}

impl<F: Float> Pages<F> {
    /// Installs the swaps that have arrived and answers them. Call it before reading what the
    /// loader was told of, so that no swap takes a page an older reading still needs.
    pub fn drain(&mut self) {
        if let Some(answer) = self.kept.take()
            && let Err(PushError::Full(answer)) = self.answers.push(answer)
        {
            self.kept = Some(answer);
            return;
        }
        for _ in 0..self.slots.slots() {
            let Ok(swap) = self.swaps.pop() else {
                break;
            };
            let answer = self.slots.install(swap);
            if let Err(PushError::Full(answer)) = self.answers.push(answer) {
                self.kept = Some(answer);
                break;
            }
        }
    }

    /// Whether a swap waits to be drained: a node that reported idle wakes for it.
    #[must_use]
    pub fn has_swaps(&self) -> bool {
        !self.swaps.is_empty()
    }

    /// The slots, read through [`FrameAccess`](tutti_dsp_sample::FrameAccess):
    /// a frame whose page is in none is absent.
    #[must_use]
    pub fn slots(&self) -> &Slots<F> {
        &self.slots
    }
}
