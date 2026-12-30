//! The background work that runs a [`VoiceFeeder`] for a graph node, and what the node's handle
//! keeps of it.

use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use tutti_graph_node::tutti_rt_notify::Notifier;
use tutti_graph_node::{BackgroundWork, Due, WorkContext, WorkError};
use tutti_rt_lock::Mutex;
use tutti_stream::{VoiceFeeder, VoiceFillProgress, VoiceSource};
use tutti_units::Seconds;

/// What a node's handle keeps of its [`VoiceReadingWork`]: it asks for failed files again and reads how
/// much the pages take.
///
/// It outlives a `prepare`: each new work of the node is made with the same one. Clones share it.
///
/// # Examples
///
/// ```
/// use tutti_nodes_stream::VoiceReadingHandle;
///
/// let handle = VoiceReadingHandle::default();
/// // No work has read anything yet.
/// assert_eq!(handle.page_bytes(), 0);
/// handle.retry();
/// ```
#[derive(Clone, Debug, Default)]
pub struct VoiceReadingHandle(Arc<SharedWithWork>);

#[derive(Debug, Default)]
struct SharedWithWork {
    /// How many times a retry was asked. A work compares it with what it last saw, so that a work
    /// on its way out does not take the request from the one that follows it.
    retry_request_count: AtomicU64,
    /// The bytes of the page buffers alive, as the work last counted them.
    page_bytes: AtomicUsize,
    /// What wakes the work made last.
    notifier: Mutex<Option<Notifier>>,
}

impl VoiceReadingHandle {
    /// Has the node's work open again the files that failed to read.
    ///
    /// The work reports each failure once, and opens that file no more until this is called. A
    /// file whose source panicked stays failed. It locks, so call it off the audio thread.
    ///
    /// See [`VoiceReadingHandle`] for an example.
    pub fn retry(&self) {
        self.0.retry_request_count.fetch_add(1, Ordering::Release);
        let notifier = self.0.notifier.lock().clone();
        if let Some(notifier) = notifier {
            notifier.notify();
        }
    }

    /// Returns the bytes of the page buffers the node's work has alive, as of its last step: 0
    /// once the work has found its processor gone.
    ///
    /// See [`VoiceReadingHandle`] for an example.
    #[must_use]
    pub fn page_bytes(&self) -> usize {
        self.0.page_bytes.load(Ordering::Relaxed)
    }
}

/// The [`BackgroundWork`] of a node whose voices read pages of files: it runs another work first
/// and then a [`VoiceFeeder`].
///
/// The other work, `W`, is what decides which files there are, such as the replacer of an
/// instrument: each step runs it before a page is read. The node gives its
/// [`VoicePages`](tutti_stream::VoicePages) to its processor, which wakes this work where
/// [`take_wake_request`](tutti_stream::VoicePages::take_wake_request) says so.
///
/// It is due at once while there are pages to read, reports a file that fails once, as a
/// [`WorkError`] with the file's name, and is done once the processor has dropped the pages. It then
/// drops the feeder, with the files and pages it has, and runs the other work once more. So a
/// processor drops what reads the files **before** its pages: what only its voices used is then let
/// go by that last step.
///
/// # Examples
///
/// ```
/// use std::convert::Infallible;
/// use std::num::NonZeroUsize;
/// use std::ops::Range;
/// use tutti_buffers::SampleFormat;
/// use tutti_graph_node::tutti_rt_notify::Notifiers;
/// use tutti_graph_node::{BackgroundWork, Due, WorkContext, WorkError};
/// use tutti_nodes_stream::tutti_graph_node;
/// use tutti_nodes_stream::tutti_stream::tutti_audio_paging::{PagedSample, SampleId, WindowFilling};
/// use tutti_nodes_stream::tutti_stream::{VoiceFeeder, VoiceSource};
/// use tutti_nodes_stream::{VoiceReadingHandle, VoiceReadingWork};
/// use tutti_units::{Amplitude, Frame, Samples, Seconds};
///
/// // A source with no file, and no other work to run.
/// # struct NoFiles;
/// # impl VoiceSource for NoFiles {
/// #     type Voice = u64;
/// #     type File = ();
/// #     type Name = &'static str;
/// #     type Error = Infallible;
/// #     fn lead(&self) -> Seconds { Seconds::new(1.0) }
/// #     fn open_files(&self) -> NonZeroUsize { NonZeroUsize::MIN }
/// #     fn sample(&self, _: &u64) -> Option<SampleId> { None }
/// #     fn level(&self, _: &u64) -> Amplitude { Amplitude::UNITY }
/// #     fn upcoming(&self, _: &u64, _: f64, _: &mut Vec<Range<Samples>>) {}
/// #     fn paged(&self, _: SampleId) -> Option<PagedSample<'_>> { None }
/// #     fn name(&self, _: SampleId) -> Option<&'static str> { None }
/// #     fn name_to_text<'a>(name: &'a &'static str) -> std::borrow::Cow<'a, str> { (*name).into() }
/// #     fn open(&self, _: SampleId) -> Result<((), SampleFormat), Infallible> {
/// #         Ok(((), SampleFormat::I16))
/// #     }
/// #     fn read(_: &mut (), _: Samples, _: &mut WindowFilling<'_>) -> Result<Samples, Infallible> {
/// #         Ok(Samples::ZERO)
/// #     }
/// # }
/// struct Nothing;
///
/// impl BackgroundWork for Nothing {
///     fn due(&mut self, _: &mut WorkContext<'_>) -> Due {
///         Due::Done
///     }
///     fn step(&mut self, _: &mut WorkContext<'_>) -> Result<(), WorkError> {
///         Ok(())
///     }
/// }
///
/// let (notifiers, _tick) = Notifiers::new();
/// let (notifier, _listener) = notifiers.notifier();
/// let handle = VoiceReadingHandle::default();
/// let (feeder, pages) = VoiceFeeder::new(NoFiles, 4);
/// let mut work = VoiceReadingWork::new(Nothing, feeder, &handle, notifier.clone());
///
/// // The processor is gone: the next step finds out.
/// drop(pages);
/// let mut cx = WorkContext::new(Frame::ZERO, &notifier);
/// work.step(&mut cx)?;
/// assert_eq!(work.due(&mut cx), Due::Done);
/// # Ok::<(), WorkError>(())
/// ```
pub struct VoiceReadingWork<S: VoiceSource, W> {
    /// `None` once it has said it is done.
    first_work: Option<W>,
    /// `None` once the pages are gone.
    feeder: Option<VoiceFeeder<S>>,
    handle: VoiceReadingHandle,
    /// The retries asked that the feeder has had.
    retry_requests_seen: u64,
    /// What the last step of the feeder said.
    last_fill_progress: Option<VoiceFillProgress>,
}

impl<S: VoiceSource, W> core::fmt::Debug for VoiceReadingWork<S, W> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("VoiceReadingWork")
            .field("last_fill_progress", &self.last_fill_progress)
            .finish_non_exhaustive()
    }
}

impl<S: VoiceSource, W: BackgroundWork> VoiceReadingWork<S, W> {
    /// Returns the work that runs `first` and then `feeder`, which `handle` reaches from now on and
    /// which `notifier` wakes.
    ///
    /// Call it in `prepare`, with the node's [notifier](tutti_graph_node::PrepareContext::notifier).
    /// It locks, so not on the audio thread.
    ///
    /// See [`VoiceReadingWork`] for an example.
    #[must_use]
    pub fn new(
        first: W,
        feeder: VoiceFeeder<S>,
        handle: &VoiceReadingHandle,
        notifier: Notifier,
    ) -> Self {
        *handle.0.notifier.lock() = Some(notifier);
        Self {
            first_work: Some(first),
            feeder: Some(feeder),
            handle: handle.clone(),
            retry_requests_seen: handle.0.retry_request_count.load(Ordering::Acquire),
            last_fill_progress: None,
        }
    }
}

impl<S, W> BackgroundWork for VoiceReadingWork<S, W>
where
    S: VoiceSource,
    S::Error: Send + Sync,
    W: BackgroundWork,
    Self: Send,
{
    fn due(&mut self, cx: &mut WorkContext<'_>) -> Due {
        let Some(feeder) = &self.feeder else {
            return Due::Done;
        };
        let first_due = match &mut self.first_work {
            Some(first) => first.due(cx),
            None => Due::Done,
        };
        // How long the voices' pages last, as the last step found.
        let time_until_empty = match self.last_fill_progress {
            Some(
                VoiceFillProgress::PageSent { time_left }
                | VoiceFillProgress::WaitingForReader { time_left }
                | VoiceFillProgress::Complete { time_left },
            ) => time_left,
            None => Seconds::ZERO,
        };
        let is_waiting = matches!(
            self.last_fill_progress,
            Some(VoiceFillProgress::WaitingForReader { .. })
        );
        let is_reading = matches!(
            self.last_fill_progress,
            Some(VoiceFillProgress::PageSent { .. })
        ) || feeder.has_messages()
            || self.handle.0.retry_request_count.load(Ordering::Acquire)
                != self.retry_requests_seen;
        let (wait, time_left) = match first_due {
            // What the other work has to do is due at once, ahead of any page.
            Due::Now { .. } => return first_due,
            _ if is_reading => {
                return Due::Now {
                    time_left: time_until_empty,
                };
            }
            Due::After { wait, time_left } => (wait, time_left),
            Due::Done => {
                self.first_work = None;
                (IDLE_CHECK_INTERVAL, None)
            }
        };
        Due::After {
            wait,
            time_left: if is_waiting {
                Some(time_until_empty)
            } else {
                time_left
            },
        }
    }

    fn step(&mut self, cx: &mut WorkContext<'_>) -> Result<(), WorkError> {
        // First, so that the feeder drops the files of what was let go.
        if let Some(first) = &mut self.first_work {
            first.step(cx)?;
        }
        let Some(feeder) = &mut self.feeder else {
            return Ok(());
        };
        let retry_request_count = self.handle.0.retry_request_count.load(Ordering::Acquire);
        if retry_request_count != self.retry_requests_seen {
            self.retry_requests_seen = retry_request_count;
            // A file that panicked stays failed, which its fault has said.
            let _ = feeder.retry();
        }
        let Ok(filled) = feeder.fill() else {
            // The only error of a step: the pages are dropped, with their processor. It may have
            // gone since `first` looked, so that looks again.
            self.feeder = None;
            self.handle.0.page_bytes.store(0, Ordering::Relaxed);
            return match &mut self.first_work {
                Some(first) => first.step(cx),
                None => Ok(()),
            };
        };
        self.last_fill_progress = Some(filled);
        let bytes = feeder.page_bytes();
        self.handle.0.page_bytes.store(bytes, Ordering::Relaxed);
        take_unreported_error(feeder).map_or(Ok(()), Err)
    }
}

/// Returns the error of a file that has failed and that was not returned before, as the
/// [`WorkError`] a node reports, with the file's name, or `None` if there is none.
///
/// A [`VoiceReadingWork`] calls it at each step. Call it yourself where you call
/// [`fill`](VoiceFeeder::fill) yourself, as a node that renders offline does.
///
/// See [`VoiceReadingWork`] for a source and its feeder.
pub fn take_unreported_error<S>(feeder: &mut VoiceFeeder<S>) -> Option<WorkError>
where
    S: VoiceSource,
    S::Error: Send + Sync,
{
    let (name, fault) = feeder.take_unreported_fault()?;
    Some(WorkError::from_shared(fault).with_name(&*S::name_to_text(&name)))
}

/// The longest wait of a work with nothing to read, as a node's replacer has it.
const IDLE_CHECK_INTERVAL: core::time::Duration = core::time::Duration::from_secs(5);
