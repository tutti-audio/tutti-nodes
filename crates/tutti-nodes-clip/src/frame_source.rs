//! What a clip's processor reads frames from: audio in memory, or the pages of a source.
//!
//! Both are read by the same [`read_along`](SampleReader::read_along) through the same processor,
//! so a clip over pages with every page in renders what a clip over memory renders.

use crate::check::{LoadedAudio, PreparedConfig};
use crate::config::ClipFloat;
use crate::place::{FrameState, read_rate_of_step};
use crate::processor::COMPOSE_AHEAD_FRAMES;
use crate::streamed::{ReadinessSpans, StreamState};
use crate::work::ClipWork;
use arc_lend::Reader;
use core::ops::Range;
use std::sync::Arc;
use tutti_buffers::{Float, PlanesMut};
use tutti_dsp_sample::{Interpolation, PlaybackPosition, SamplePoint, SampleReader};
use tutti_rt_metrics::{CounterWriter, GaugeWriter};
use tutti_rt_notify::Notifier;
use tutti_stream::Pages;
use tutti_stream::tutti_audio_paging::Slots;
use tutti_stream::tutti_dsp_sample::FrameAccess;
use tutti_timeline::Transport;
use tutti_units::{Frame, ReadPosition, Samples};

/// Something that frames arrive in from another thread.
pub(crate) trait DrainArrivals {
    /// Takes in what has arrived.
    fn drain(&mut self);
}

/// Takes in what has arrived in `arrivals`, and only then borrows what was published.
///
/// Whoever sends to `arrivals` read the publications before it sent, so what is borrowed after
/// the drain is at least as new as what it saw: a page it took out of a slot is not one that the
/// borrowed values still need for an older reading.
pub(crate) fn drain_then_borrow<D: DrainArrivals + ?Sized, T>(
    arrivals: &mut D,
    borrow: impl FnOnce(&mut D) -> T,
) -> T {
    arrivals.drain();
    borrow(arrivals)
}

/// Where a processor reads a clip's frames from.
pub(crate) trait FrameSource<F: Float>: DrainArrivals + Send + 'static {
    /// The audio a value of the clip holds.
    type Audio: Send + Sync + 'static;

    /// Makes silent, as absent, each of `states` whose frames, with those its path runs on to,
    /// are not all there to read.
    fn mark_states_not_loaded(
        &mut self,
        _clip: &PreparedConfig<F, Self::Audio>,
        _states: &mut [FrameState],
    ) {
    }

    /// Reads what the block at the output frame `from` needs, for a node that reads for itself,
    /// as in an offline render.
    fn read_ahead_offline(&mut self, _from: Frame) {}

    /// Whether a retry waits for the node to read for itself, so that it must be called.
    fn has_retry_to_read(&self) -> bool {
        false
    }

    /// Whether nothing can sound until someone asks for it anew, so that the node may sleep.
    fn is_silent_until_retry(&self) -> bool {
        false
    }

    /// Whether what is not loaded will not come: the source failed, and no retry waits.
    fn has_failed(&self) -> bool {
        false
    }

    /// Says that `frames` frames of a block were changed because pages were not loaded.
    fn count_not_loaded(&mut self, _frames: usize) {}

    /// Wakes whoever waits for the node to be ready.
    fn notify_ready(&self) {}

    /// The retries asked for since the node was made.
    fn retry_count(&self) -> u64 {
        0
    }

    /// Whether a retry was asked for that the work has not taken.
    fn is_retrying(&self) -> bool {
        false
    }

    /// Whether, under `transport` and the value of generation `value`, the node has what it is
    /// prepared with. Rolling, the frames composed ahead, which `waits_for_pages` says are not all
    /// there. Stopped, what a play from there reads first. And with a change that waits, what the
    /// place it moves to reads first.
    fn is_prepared_for(
        &mut self,
        _transport: &Transport,
        _value: u64,
        _is_stopped: bool,
        _has_waiting_change: bool,
        _waits_for_pages: bool,
    ) -> bool {
        true
    }

    /// The output frames before a clip may sound that a node has to be called again: those it
    /// composes ahead, or what whoever loads for it looks ahead.
    fn wake_lead_frames(&self) -> u64 {
        COMPOSE_AHEAD_FRAMES as u64
    }

    /// Says that the block ended before the output frame `next`.
    fn note_block_end(&mut self, _next: Frame) {}

    /// Whether something waits to be drained: a node that reported idle wakes for it.
    fn has_arrivals(&mut self) -> bool;

    /// Whether all that a priming at the source position `first` reads is there, at `rate` source
    /// frames a frame.
    #[cfg(feature = "fft")]
    fn has_priming_pages(
        &mut self,
        _clip: &PreparedConfig<F, Self::Audio>,
        _first: i128,
        _rate: f64,
    ) -> bool {
        true
    }

    /// [`SampleReader::read_along`] over the clip's frames. Whether the read was taken.
    fn read_along(
        &mut self,
        audio: &Self::Audio,
        reader: &SampleReader,
        interpolation: Interpolation<'_, F>,
        positions: &[PlaybackPosition],
        out: &mut PlanesMut<'_, F>,
        missing: &mut [bool],
    ) -> bool;
}

/// The audio a value holds.
pub(crate) struct AudioInMemory {
    /// Who to notify that the node has become ready: the work of a node that has to be primed.
    pub(crate) ready_notifier: Option<Notifier>,
}

impl DrainArrivals for AudioInMemory {
    fn drain(&mut self) {}
}

impl<F: Float + SamplePoint<F>> FrameSource<F> for AudioInMemory {
    type Audio = LoadedAudio<F>;

    fn has_arrivals(&mut self) -> bool {
        false
    }

    fn notify_ready(&self) {
        if let Some(notifier) = &self.ready_notifier {
            notifier.notify();
        }
    }

    fn read_along(
        &mut self,
        audio: &LoadedAudio<F>,
        reader: &SampleReader,
        interpolation: Interpolation<'_, F>,
        positions: &[PlaybackPosition],
        out: &mut PlanesMut<'_, F>,
        missing: &mut [bool],
    ) -> bool {
        audio.as_ref().is_some_and(|audio| {
            audio
                .read_along(reader, interpolation, positions, out, missing)
                .is_ok()
        })
    }
}

/// The pages of a source.
pub(crate) struct AudioInPages<F: ClipFloat> {
    pub(crate) pages: Pages<F>,
    /// One past the output frame the node is at, or 0 before its first block: what the work
    /// plans from while the transport rolls.
    pub(crate) node_position: GaugeWriter<u64>,
    /// The frames of a page.
    pub(crate) page_frames: usize,
    /// The output frames the work plans ahead of [`node_position`](Self::node_position): a node
    /// that sleeps is called again this long before its clip may sound, so that its pages are asked
    /// for in time.
    pub(crate) lookahead_frames: u64,
    pub(crate) not_loaded_counter: CounterWriter<Samples>,
    /// Who to tell of missing frames: the node's work.
    pub(crate) work_notifier: Option<Notifier>,
    pub(crate) stream_state: Arc<StreamState>,
    /// The work itself, for a node that reads for itself.
    pub(crate) own_work: Option<Box<ClipWork<F>>>,
    /// What the work says has to be loaded for the node to be ready.
    pub(crate) readiness_spans: Reader<Option<ReadinessSpans>>,
}

impl<F: ClipFloat> AudioInPages<F> {
    fn wake_work(&self) {
        if let Some(notifier) = &self.work_notifier
            && !self.stream_state.is_failed()
        {
            notifier.notify();
        }
    }
}

impl<F: ClipFloat> DrainArrivals for AudioInPages<F> {
    fn drain(&mut self) {
        self.pages.drain();
    }
}

impl<F: ClipFloat> FrameSource<F> for AudioInPages<F> {
    type Audio = LoadedAudio<F>;

    fn mark_states_not_loaded(
        &mut self,
        clip: &PreparedConfig<F, LoadedAudio<F>>,
        states: &mut [FrameState],
    ) {
        let page = self.page_frames;
        let pages = &self.pages;
        let there = |from: i128, to: i128, step: f64| {
            // A vocoder reads about the path, not on it alone, and ahead of it.
            let (mut first, mut last) = (from.min(to), from.max(to));
            if let Some(read_range) = clip.vocoder_read_range {
                let rate = step / ReadPosition::COUNTS_PER_FRAME;
                (first, last) = read_range.positions_read_about(first, last, rate);
            }
            let path = PlaybackPosition::new(first)..=PlaybackPosition::new(last);
            let spans = clip.reader_to_file_end.touched(
                path,
                clip.interpolation(),
                read_rate_of_step(step),
            );
            spans
                .as_slice()
                .iter()
                .all(|span| is_span_loaded(pages.slots(), page, span))
        };
        // In one go first, which is all a clip with its pages in asks for.
        let whole = states
            .iter()
            .filter(|state| state.sounds)
            .map(|state| {
                (
                    state.position,
                    state.position_after(COMPOSE_AHEAD_FRAMES),
                    state.step.abs(),
                )
            })
            .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1), a.2.max(b.2)));
        if whole.is_none_or(|(from, to, step)| there(from, to, step)) {
            return;
        }
        for state in states.iter_mut().filter(|state| state.sounds) {
            if !there(
                state.position,
                state.position_after(COMPOSE_AHEAD_FRAMES),
                state.step,
            ) {
                state.sounds = false;
                state.is_not_loaded = true;
            }
        }
    }

    fn wake_lead_frames(&self) -> u64 {
        self.lookahead_frames
    }

    #[cfg(feature = "fft")]
    fn has_priming_pages(
        &mut self,
        clip: &PreparedConfig<F, LoadedAudio<F>>,
        first: i128,
        rate: f64,
    ) -> bool {
        let Some(read_range) = clip.vocoder_read_range else {
            return true;
        };
        // The frames composed ahead, which the priming ends with.
        let ahead = (rate * COMPOSE_AHEAD_FRAMES as f64 * ReadPosition::COUNTS_PER_FRAME) as i128;
        let (from, to) = read_range.positions_read_about(first, first.saturating_add(ahead), rate);
        let path = PlaybackPosition::new(from)..=PlaybackPosition::new(to);
        let step = read_rate_of_step(rate * ReadPosition::COUNTS_PER_FRAME);
        let spans = clip
            .reader_to_file_end
            .touched(path, clip.interpolation(), step);
        let page = self.page_frames;
        spans
            .as_slice()
            .iter()
            .all(|span| is_span_loaded(self.pages.slots(), page, span))
    }

    fn has_retry_to_read(&self) -> bool {
        self.own_work.is_some() && self.stream_state.is_retrying()
    }

    fn is_silent_until_retry(&self) -> bool {
        self.stream_state.is_silent_until_retry()
    }

    fn has_failed(&self) -> bool {
        self.stream_state.is_failed() && !self.stream_state.is_retrying()
    }

    fn is_prepared_for(
        &mut self,
        transport: &Transport,
        value: u64,
        is_stopped: bool,
        has_waiting_change: bool,
        waits_for_pages: bool,
    ) -> bool {
        if !is_stopped && (waits_for_pages || !has_waiting_change) {
            return !waits_for_pages;
        }
        let (page, pages) = (self.page_frames, &self.pages);
        let needed = self.readiness_spans.lend();
        needed
            .as_ref()
            // The list of this transport and this value, not of ones before them.
            .filter(|needed| {
                needed.config_version == value
                    && (std::ptr::eq(&*needed.transport, transport)
                        || *needed.transport == *transport)
            })
            .is_some_and(|needed| {
                needed
                    .spans
                    .iter()
                    .all(|span| is_span_loaded(pages.slots(), page, span))
            })
    }

    fn read_ahead_offline(&mut self, from: Frame) {
        if let Some(mut work) = self.own_work.take() {
            let was_failed = self.stream_state.is_failed();
            work.read_all_needed(from, || self.drain());
            self.own_work = Some(work);
            // No work fails here to be asked, so who waits for readiness is notified of it.
            if !was_failed
                && self.stream_state.is_failed()
                && let Some(notifier) = &self.work_notifier
            {
                notifier.notify();
            }
        }
    }

    fn count_not_loaded(&mut self, frames: usize) {
        self.not_loaded_counter.add(Samples::new(frames));
        self.wake_work();
    }

    fn notify_ready(&self) {
        self.wake_work();
    }

    fn retry_count(&self) -> u64 {
        self.stream_state.retry_count()
    }

    fn is_retrying(&self) -> bool {
        self.stream_state.is_retrying()
    }

    fn note_block_end(&mut self, next: Frame) {
        self.node_position.set(next.get().saturating_add(1));
    }

    fn has_arrivals(&mut self) -> bool {
        self.pages.has_swaps()
    }

    fn read_along(
        &mut self,
        _: &LoadedAudio<F>,
        reader: &SampleReader,
        interpolation: Interpolation<'_, F>,
        positions: &[PlaybackPosition],
        out: &mut PlanesMut<'_, F>,
        missing: &mut [bool],
    ) -> bool {
        reader
            .read_along(self.pages.slots(), interpolation, positions, out, missing)
            .is_ok()
    }
}

/// Whether every frame of `span` is in the slots, whose pages are `page` frames long. A page
/// holds its frames from its first, so the last of the span's in it stands for them.
fn is_span_loaded<F: Float>(slots: &Slots<F>, page: usize, span: &Range<Samples>) -> bool {
    let (mut from, end) = (span.start.get(), span.end.get());
    while from < end {
        let last = end.min((from / page + 1).saturating_mul(page)) - 1;
        if slots.get(0, last).is_none() {
            return false;
        }
        from = last + 1;
    }
    true
}

#[cfg(test)]
mod tests;
