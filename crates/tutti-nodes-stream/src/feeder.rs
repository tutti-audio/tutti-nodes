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

/// A request to have frames of a source loaded, the most urgent first.
///
/// The frames are counted in the source, from its start. See the
/// [crate page](crate#examples) for an example.
#[derive(Clone, Debug, Default)]
pub struct LoadRequest<'a> {
    /// The spans of frames, the most urgent first.
    pub spans: &'a [Range<Samples>],
    /// Set by [`Feeder::fill`]: the first frame it could not load, as no slot was free.
    pub first_not_loaded: Option<Refused>,
}

impl<'a> LoadRequest<'a> {
    /// Creates a request for `spans`.
    ///
    /// See the [crate page](crate#examples) for an example.
    #[must_use]
    pub fn new(spans: &'a [Range<Samples>]) -> Self {
        Self {
            spans,
            first_not_loaded: None,
        }
    }
}

/// What one [`Feeder::fill`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillProgress {
    /// A swap was sent: a page read from the source, or a slot to empty. Call again.
    PageSent,
    /// A requested page has no slot or no buffer until the reading side answers: it must drain.
    WaitingForReader,
    /// Every requested page has been sent. The reading side has them once it has drained.
    Complete,
}

/// The reason [`Feeder::fill`] did nothing more.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FeedError {
    /// The [`Pages`] were dropped: nothing reads what would be sent.
    #[error("the reading side of the pages was dropped")]
    ReaderDropped,
    /// The source failed; [`Feeder::fault`] says how.
    #[error("the source of the pages failed")]
    SourceFailed,
}

/// How a source failed.
///
/// A [`Feeder`] keeps it until [`Feeder::retry`].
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

/// The error of a retry after a panic.
///
/// A panic leaves the source's state unknown, so it is not read again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the source panicked, so it is not read again")]
pub struct SourcePanicked;

/// The loading side of a long source: it reads the pages you ask for and sends them to its [`Pages`].
///
/// A *page* is a fixed number of frames. A *slot* is a place for one loaded page on the reading
/// side. Run `Feeder` off the audio thread. It starts no thread, and [`fill`](Self::fill) is one
/// bounded step, at most one page read. It never waits for the reading side and blocks only in the
/// source.
///
/// # Examples
///
/// See the [crate page](crate#examples) for a source loaded and read.
///
/// # Failures
///
/// A read that fails or panics, or a source that ends early, faults the feeder. The frames before
/// the failure are sent, and every later step reports the fault until [`retry`](Self::retry).
///
/// # Memory
///
/// At most one page buffer for each slot, plus two, is alive. Once nothing is requested and the
/// reading side has answered, none is.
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
    /// Creates the two sides of `source`: a `Feeder` to load it and [`Pages`] to read it.
    ///
    /// - `page` is the frames in a page. It must be a power of two.
    /// - `playing_slots` is the number of slots for what is about to be played.
    /// - `pinned` is the number of slots for what is to stay loaded.
    ///
    /// It allocates the two queues and the slots. The buffer that [`fill`](Self::fill) reads into
    /// is made at the first load, and page buffers as pages are first requested. A feeder with nothing
    /// to load keeps no audio.
    ///
    /// # Errors
    ///
    /// Returns [`ShapeError`] if `page` is not a power of two, if the source has no channels, or if
    /// the source is too long for pages of this size.
    ///
    /// # Examples
    ///
    /// A page of 3000 frames is not a power of two:
    ///
    /// ```
    /// use std::num::NonZeroUsize;
    /// use tutti_buffers::AudioBuf;
    /// use tutti_nodes_stream::{Feeder, MemorySource};
    /// use tutti_units::SampleRate;
    ///
    /// let source = MemorySource::new(AudioBuf::from_mono(SampleRate::HZ_48000, &[0.0f32; 8]));
    /// let page = NonZeroUsize::new(3000).unwrap();
    /// let slots = NonZeroUsize::new(2).unwrap();
    /// assert!(Feeder::<f32, _>::new(source, page, slots, 0).is_err());
    /// ```
    pub fn new(
        source: T,
        page: NonZeroUsize,
        playing_slots: NonZeroUsize,
        pinned: usize,
    ) -> Result<(Self, Pages<F>), ShapeError> {
        let spec = source.spec();
        let channels = spec.channels.channels();
        let shape = PageShape::new(source.frames(), channels, page)?;
        let (planner, slots) = paging::<F>(shape, playing_slots, pinned);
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

    /// Returns the source's channels and sample rate.
    #[must_use]
    pub fn spec(&self) -> SignalSpec {
        self.spec
    }

    /// Returns the source's length.
    #[must_use]
    pub fn frames(&self) -> Samples {
        self.shape.frames()
    }

    /// Returns the number of page buffers alive now, on both sides.
    ///
    /// It is at most one for each slot plus two.
    #[must_use]
    pub fn buffers(&self) -> usize {
        self.buffers
    }

    /// Returns `true` if every page with a frame of `frames` has been sent to the [`Pages`].
    ///
    /// They have it once they have [drained](Pages::drain). A page on its way out is not sent, nor
    /// is one the source gave only part of. An empty range counts as sent, and frames past the
    /// source's end do not count.
    ///
    /// # Examples
    ///
    /// ```
    /// # use std::num::NonZeroUsize;
    /// # use tutti_buffers::AudioBuf;
    /// # use tutti_nodes_stream::{Feeder, FillProgress, MemorySource, LoadRequest};
    /// # use tutti_units::{SampleRate, Samples};
    /// # let source = MemorySource::new(AudioBuf::from_mono(SampleRate::HZ_48000, &[0.0f32; 10_000]));
    /// # let page = NonZeroUsize::new(1024).unwrap();
    /// # let slots = NonZeroUsize::new(4).unwrap();
    /// let (mut feeder, _pages) = Feeder::<f32, _>::new(source, page, slots, 0)?;
    /// let start = Samples::new(0)..Samples::new(1000);
    /// assert!(!feeder.sent(start.clone()));
    ///
    /// let spans = [start.clone()];
    /// while feeder.fill(&mut LoadRequest::new(&spans), &mut [])? == FillProgress::PageSent {}
    /// assert!(feeder.sent(start));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn sent(&self, frames: Range<Samples>) -> bool {
        self.planner.sent(frames)
    }

    /// Returns how the source failed, if it did and [`retry`](Self::retry) has not cleared it.
    #[must_use]
    pub fn fault(&self) -> Option<&Fault<T::Error>> {
        self.fault.as_ref()
    }

    /// Returns the source, such as to close its file after a fault. The next
    /// [`fill`](Self::fill) after a [`retry`](Self::retry) seeks it before it reads.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::num::NonZeroUsize;
    /// use tutti_buffers::AudioBuf;
    /// use tutti_nodes_stream::{ClipSource, Feeder, MemorySource};
    /// use tutti_units::{Frame, SampleRate};
    ///
    /// let source = MemorySource::new(AudioBuf::from_mono(SampleRate::HZ_48000, &[0.0f32; 8]));
    /// let page = NonZeroUsize::new(4).unwrap();
    /// let slots = NonZeroUsize::new(2).unwrap();
    /// let (mut feeder, _pages) = Feeder::<f32, _>::new(source, page, slots, 0)?;
    /// assert_eq!(ClipSource::<f32>::position(feeder.source_mut()), Frame::ZERO);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn source_mut(&mut self) -> &mut T {
        &mut self.source
    }

    /// Clears a fault, so that the next [`fill`](Self::fill) reads again.
    ///
    /// # Errors
    ///
    /// Returns [`SourcePanicked`] after a panic. That fault is kept for good.
    pub fn retry(&mut self) -> Result<(), SourcePanicked> {
        if matches!(self.fault, Some(Fault::Panicked(_))) {
            return Err(SourcePanicked);
        }
        self.fault = None;
        Ok(())
    }

    /// Loads one step of what you ask for: at most one page read and sent.
    ///
    /// `upcoming` fills the slots for what is about to be played. Each of `targets` then fills the
    /// pinned slots, all of it or none. A [`LoadRequest`] is marked where the slots ran out.
    ///
    /// Frames are counted in the source, and what lies past its end is left out. With nothing
    /// requested, the slots are emptied.
    ///
    /// # Errors
    ///
    /// Returns [`FeedError::ReaderDropped`] once the [`Pages`] are dropped. Returns
    /// [`FeedError::SourceFailed`] on the step that meets a fault and on every one after it.
    ///
    /// # Examples
    ///
    /// See the [crate page](crate#examples).
    pub fn fill(
        &mut self,
        upcoming: &mut LoadRequest<'_>,
        targets: &mut [LoadRequest<'_>],
    ) -> Result<FillProgress, FeedError> {
        if self.swaps.is_abandoned() {
            return Err(FeedError::ReaderDropped);
        }
        self.collect();
        if self.fault.is_some() {
            return Err(FeedError::SourceFailed);
        }
        let nothing = upcoming.spans.is_empty() && targets.iter().all(|t| t.spans.is_empty());
        let buffers = self.planner.slots() + SPARE;
        let mut plan = self.planner.plan();
        upcoming.first_not_loaded = plan.ahead(upcoming.spans).err();
        for target in targets {
            target.first_not_loaded = plan.target(target.spans).err();
        }
        let swap = match plan.step() {
            Step::Load(loading) => {
                if self.spare.iter().all(Option::is_none) && self.buffers >= buffers {
                    return Ok(FillProgress::WaitingForReader);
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
                let (frames_read, fault) = read_page(
                    &mut self.source,
                    &self.fuse,
                    &mut self.read,
                    self.spec.channels.channels(),
                    loading.frames(),
                    self.seek,
                );
                self.seek = fault.is_some();
                self.fault = fault;
                if frames_read == 0 {
                    return Err(FeedError::SourceFailed);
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
                    frames_read,
                ) {
                    Ok(swap) => swap,
                    // A page of another shape, which a feeder's own buffers are not.
                    Err(page) => {
                        self.keep(page);
                        return Ok(FillProgress::WaitingForReader);
                    }
                }
            }
            Step::Empty(emptying) => emptying.send(),
            Step::Waiting => return Ok(FillProgress::WaitingForReader),
            Step::Sent => {
                if nothing && self.planner.unanswered() == 0 {
                    for spare in &mut self.spare {
                        self.buffers -= usize::from(spare.take().is_some());
                    }
                }
                return Ok(FillProgress::Complete);
            }
        };
        // The ring has room for a swap a slot, and a slot has at most one unanswered.
        let _ = self.swaps.push(swap);
        if self.fault.is_some() {
            return Err(FeedError::SourceFailed);
        }
        Ok(FillProgress::PageSent)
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
    let requested_frames = span.end.get() - span.start.get();
    let ran = fuse.run(|| {
        if (seek || source.position() != start)
            && let Err(error) = source.seek(start)
        {
            return (0, Some(Fault::Source(error)));
        }
        let len = channels.interleaved_len(Samples::new(requested_frames));
        let Ok(out) = InterleavedMut::new(&mut into[..len], channels) else {
            // A page of whole frames is whole frames of the buffer.
            return (0, None);
        };
        match source.read(out) {
            Ok(read) if read.get() >= requested_frames => (requested_frames, None),
            Ok(read) => (
                read.get(),
                Some(Fault::EndedEarly {
                    frame: start + read,
                }),
            ),
            Err(error) => {
                // At most the frames asked for.
                let read = source.position().get().saturating_sub(start.get()) as usize;
                (read.min(requested_frames), Some(Fault::Source(error)))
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
    frames_read: usize,
) -> Result<Swap<F>, Box<Page<F>>> {
    let mut filling = loading.fill(page)?;
    let width = channels.count();
    for c in 0..width {
        if let Some(plane) = filling.plane_mut(c) {
            for (frame, sample) in plane.iter_mut().take(frames_read).enumerate() {
                *sample = read[frame * width + c];
            }
        }
    }
    filling.truncate(Samples::new(frames_read));
    Ok(filling.send())
}

/// The reading side of a long source: the loaded pages, for the audio thread.
///
/// Nothing here allocates, frees, locks or waits, and no call swaps more than one page for each
/// slot. The page buffers are freed when this is dropped, which must be off the audio thread.
///
/// # Examples
///
/// See the [crate page](crate#examples).
#[derive(Debug)]
pub struct Pages<F: Float> {
    slots: Slots<F>,
    swaps: Consumer<Swap<F>>,
    answers: Producer<Swap<F>>,
    /// An answer the ring had no room for, so that its buffer is not freed here.
    kept: Option<Swap<F>>,
}

impl<F: Float> Pages<F> {
    /// Takes in the pages that have arrived, and answers for them.
    ///
    /// Call it before you read what you told the loader you need, so that a new page does not
    /// replace one that an older read still needs.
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

    /// Returns `true` if pages wait to be [drained](Self::drain).
    ///
    /// A node that was resting wakes for them.
    #[must_use]
    pub fn has_swaps(&self) -> bool {
        !self.swaps.is_empty()
    }

    /// Returns the loaded pages, read through [`FrameAccess`](tutti_dsp_sample::FrameAccess).
    ///
    /// A frame whose page is not loaded is absent.
    #[must_use]
    pub fn slots(&self) -> &Slots<F> {
        &self.slots
    }
}
