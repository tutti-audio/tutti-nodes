//! What a streamed clip keeps loaded, and what its reading work tells the processor.

use core::ops::Range;
use std::num::NonZeroUsize;
use std::sync::Arc;

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use tutti_dsp_sample::ReadRate;
use tutti_graph_node::WorkError;
use tutti_rt_lock::Mutex;
use tutti_rt_notify::Notifier;
use tutti_rt_panic::catch;
use tutti_timeline::Transport;
use tutti_units::{Samples, Seconds};

use crate::processor::COMPOSE_AHEAD_FRAMES;

/// Source frames beyond what was asked for that a read may touch: the frames composed ahead, at
/// the highest speed a fade reads at.
pub(crate) const READ_MARGIN_FRAMES: u64 = 3 * COMPOSE_AHEAD_FRAMES as u64;

/// The places a streamed clip keeps loaded besides the cues.
pub(crate) const LOOP_AND_SEEK_TARGETS: usize = 2;

/// What a node needs in its slots to be ready, under one transport and config: what a play from a
/// stopped transport's place reads first, and what the place a waiting change moves to does.
#[derive(Debug)]
pub(crate) struct ReadinessSpans {
    pub(crate) transport: Arc<Transport>,
    pub(crate) config_version: u64,
    /// The source frames that have to be loaded.
    pub(crate) spans: Box<[Range<Samples>]>,
}

/// What a streamed clip's work, its processor and its controls tell each other.
#[derive(Default)]
pub(crate) struct StreamState {
    /// The source failed, and no [`retry`](crate::ClipControls::retry) has asked for another try.
    failed: AtomicBool,
    retrying: AtomicBool,
    /// The retries asked for: each one is a new request to be ready for.
    retry_count: AtomicU64,
    fault: Mutex<Option<WorkError>>,
    /// What the errors call the sound: the name of the one set last.
    sound_name: Mutex<Option<Arc<str>>>,
    /// Who to tell of a retry: the node's work.
    notifier: Mutex<Option<Notifier>>,
    /// The bytes of the pages alive.
    pub(crate) memory_bytes: AtomicUsize,
    /// The number of the work of the node's last `prepare`, and the latest of those that were
    /// dropped. The first is 1.
    last_work_number: AtomicUsize,
    last_dropped_work_number: AtomicUsize,
    /// The places playback can jump to whose pages found no room, as of the last step.
    pub(crate) jump_targets_without_room: AtomicUsize,
}

impl StreamState {
    /// For the audio thread, which does not wake the work of a clip that has failed.
    /// Whether nothing can sound until a retry: failed, with no page held.
    pub(crate) fn is_silent_until_retry(&self) -> bool {
        self.is_failed() && !self.is_retrying() && self.memory_bytes.load(Ordering::Relaxed) == 0
    }

    pub(crate) fn is_failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }

    pub(crate) fn is_retrying(&self) -> bool {
        self.retrying.load(Ordering::Acquire)
    }

    pub(crate) fn retry_count(&self) -> u64 {
        self.retry_count.load(Ordering::Acquire)
    }

    pub(crate) fn sound_name(&self) -> Option<Arc<str>> {
        self.sound_name.lock().clone()
    }

    pub(crate) fn set_sound_name(&self, name: Option<Arc<str>>) {
        *self.sound_name.lock() = name;
    }

    pub(crate) fn fault(&self) -> Option<WorkError> {
        self.fault.lock().clone()
    }

    pub(crate) fn set_failed(&self, error: WorkError) {
        *self.fault.lock() = Some(error);
        self.failed.store(true, Ordering::Release);
    }

    pub(crate) fn retry(&self) {
        if !self.is_failed() {
            return;
        }
        self.retrying.store(true, Ordering::Release);
        // After the flag, so that who sees the count sees the retry as asked for or as taken.
        self.retry_count.fetch_add(1, Ordering::Release);
        if let Some(notifier) = self.notifier.lock().as_ref() {
            notifier.notify();
        }
    }

    /// Takes a retry asked for, and clears the failure it is for.
    pub(crate) fn take_retry(&self) -> bool {
        let retrying = self.retrying.swap(false, Ordering::AcqRel);
        if retrying {
            self.clear_failure();
        }
        retrying
    }

    fn clear_failure(&self) {
        let fault = self.fault.lock().take();
        // The source's error may panic as it is dropped.
        let _ = catch(|| drop(fault));
        self.failed.store(false, Ordering::Release);
    }

    /// Whether nothing reads for the clip any more.
    pub(crate) fn has_no_work(&self) -> bool {
        let ended = self.last_dropped_work_number.load(Ordering::Acquire);
        ended != 0 && ended == self.last_work_number.load(Ordering::Acquire)
    }

    /// Says that the work numbered `work` was dropped, with the pages it kept.
    pub(crate) fn mark_work_dropped(&self, work: usize) {
        // In one step, as the work of an earlier `prepare` may be dropped after the next has
        // begun, on another thread.
        self.last_dropped_work_number
            .fetch_max(work, Ordering::AcqRel);
    }

    /// Starts over, for a new work that is told of retries through `notifier`, and returns its
    /// number.
    pub(crate) fn start_new_work(&self, notifier: Option<Notifier>) -> usize {
        *self.notifier.lock() = notifier;
        self.retrying.store(false, Ordering::Release);
        self.clear_failure();
        self.last_work_number
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1)
    }
}

/// How much a streamed clip loads, set when it is made.
///
/// A *page* is a fixed number of frames of the source, and the *lookahead* is how far ahead of the
/// playhead it is read. The default is pages of 8192 frames, one second of lookahead, half a second
/// of margin, up to twice the source's speed and no cues.
///
/// # Memory
///
/// With the default, once the clip is ready and a block has rendered, a clip of a stereo source in
/// `f32` has at most 15 page buffers of 64 KiB (0.9 MiB) for what is about to sound, and none while
/// it is further off than the lookahead. A clip that keeps its pitch also keeps the pages its
/// priming reads where it next sounds, however far off that is. Where its loop wraps within what is
/// read ahead it has up to 17, and where that loop is blended at its wrap, which reads two places
/// of the sound at once, up to 29 (1.8 MiB).
///
/// Each place playback can jump to where it sounds adds at most 8 (512 KiB): the loop's start while
/// a loop is on, a queued jump, and each cue. While seeks come faster than pages load, the pages of
/// places left stay until a `fill` has nothing more to read. A clip can then have 45 buffers, and 8
/// more for each cue there is room for.
///
/// The memory grows with the channels, the lookahead, the margin, the cues and the fastest speed,
/// up to the source's own pages and two more.
///
/// # Examples
///
/// The default, with room for four cues:
///
/// ```
/// use tutti_nodes_clip::StreamCapacity;
///
/// let capacity = StreamCapacity { cues: 4, ..StreamCapacity::default() };
/// assert_eq!(capacity.page.get(), 8192);
/// assert_eq!(capacity.lookahead.get(), 1.0);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct StreamCapacity {
    /// The frames of a page, a power of two: what one step of reading reads.
    pub page: NonZeroUsize,
    /// How far ahead of the playhead the source is read: finite, and zero or longer. One longer
    /// than the source needs keeps no more than the source's pages.
    ///
    /// A clip reads at least as far ahead as the longest block of its graph, and a stretched clip
    /// as far as its priming takes, where this is shorter.
    pub lookahead: Seconds,
    /// How much is kept loaded from each place playback can jump to on, so that playback can jump
    /// there without waiting and the feeder has that long to read what follows: finite, and zero or
    /// longer.
    pub margin: Seconds,
    /// How many cues [`ClipControls::set_cues`](crate::ClipControls::set_cues) takes at most. Each
    /// has slots for its margin, as the loop's start and a queued jump have.
    pub cues: usize,
    /// The fastest the clip is read, in source frames an output frame: a value that reads faster
    /// is refused.
    pub max_speed: ReadRate,
}

impl Default for StreamCapacity {
    fn default() -> Self {
        Self {
            page: NonZeroUsize::new(8192).unwrap_or(NonZeroUsize::MIN),
            lookahead: Seconds::new(1.0),
            margin: Seconds::new(0.5),
            cues: 0,
            max_speed: ReadRate::clamped(2.0),
        }
    }
}

impl StreamCapacity {
    /// The output frames planned ahead at `rate` output frames a second: the lookahead, the frames
    /// a node composes past its block and those it runs on past a jump.
    pub(crate) fn lookahead_frames(&self, rate: f64) -> u64 {
        let ahead = self.lookahead.get() * rate;
        (ahead.min(f64::from(u32::MAX)).ceil() as u64).saturating_add(READ_MARGIN_FRAMES)
    }

    /// The output frames kept loaded from a target on: the margin, and the frames a node
    /// composes past the jump there and runs on past its block.
    pub(crate) fn jump_margin_frames(&self, rate: f64) -> u64 {
        let margin = self.margin.get() * rate;
        (margin.min(f64::from(u32::MAX)).ceil() as u64).saturating_add(READ_MARGIN_FRAMES)
    }

    /// The slots kept for the targets: each has the pages its margin reads at the fastest speed,
    /// and one at each end for where it starts and what an interpolation reaches.
    pub(crate) fn jump_target_slot_count(&self, rate: f64, vocoder_frames: usize) -> usize {
        let frames = (self.jump_margin_frames(rate) as f64 * self.max_speed.get()).ceil() as usize;
        let frames = frames.saturating_add(vocoder_frames);
        frames
            .div_ceil(self.page.get())
            .saturating_add(2)
            .saturating_mul(LOOP_AND_SEEK_TARGETS.saturating_add(self.cues))
    }

    /// The slots of the pages about to sound, for a `window` of output frames planned ahead.
    pub(crate) fn playing_slot_count(
        &self,
        lookahead_frames: u64,
        vocoder_frames: usize,
    ) -> NonZeroUsize {
        let frames = (lookahead_frames as f64 * self.max_speed.get()).ceil() as usize;
        let frames = frames.saturating_add(vocoder_frames);
        // A loop's blend reads a second place of the sound beside the first, at the most as long
        // as the window.
        let frames = frames.saturating_mul(2);
        // A span starts and ends part of the way through a page, and a loop that wraps within
        // the window reads two spans.
        NonZeroUsize::MIN.saturating_add(frames.div_ceil(self.page.get()).saturating_add(2))
    }
}
