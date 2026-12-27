//! What a clip's processor reads frames from: audio in memory, or the pages of a source.
//!
//! Both are read by the same [`read_along`](SampleReader::read_along) through the same processor,
//! so a clip over pages with every page in renders what a clip over memory renders.

use crate::check::{LoadedAudio, PreparedConfig};
use crate::config::ClipFloat;
use crate::place::{State, path_rate};
use crate::processor::AHEAD;
use crate::streamed::{StoppedNeeds, StreamState};
use crate::work::ClipWork;
use arc_lend::Reader;
use core::ops::Range;
use std::sync::Arc;
use tutti_buffers::{Float, PlanesMut};
use tutti_dsp_sample::{Interpolation, PlaybackPosition, SamplePoint, SampleReader};
use tutti_nodes_stream::Pages;
use tutti_nodes_stream::tutti_dsp_paging::Slots;
use tutti_nodes_stream::tutti_dsp_sample::FrameAccess;
use tutti_rt_metrics::{CounterWriter, GaugeWriter};
use tutti_rt_notify::Notifier;
use tutti_timeline::Transport;
use tutti_units::{Frame, ReadPosition, Samples};

/// Something that frames arrive in from another thread.
pub(crate) trait Drain {
    /// Takes in what has arrived.
    fn drain(&mut self);
}

/// Takes in what has arrived in `arrivals`, and only then borrows what was published.
///
/// Whoever sends to `arrivals` read the publications before it sent, so what is borrowed after
/// the drain is at least as new as what it saw: a page it took out of a slot is not one that the
/// borrowed values still need for an older reading.
pub(crate) fn drain_then_borrow<D: Drain + ?Sized, T>(
    arrivals: &mut D,
    borrow: impl FnOnce(&mut D) -> T,
) -> T {
    arrivals.drain();
    borrow(arrivals)
}

/// Where a processor reads a clip's frames from.
pub(crate) trait Material<F: Float>: Drain + Send + 'static {
    /// The audio a value of the clip holds.
    type Audio: Send + Sync + 'static;

    /// Makes silent, as absent, each of `states` whose frames, with those its path runs on to,
    /// are not all there to read.
    fn mark(&mut self, _clip: &PreparedConfig<F, Self::Audio>, _states: &mut [State]) {}

    /// Reads what the block at the output frame `from` needs, for a node that reads for itself,
    /// as in an offline render.
    fn load(&mut self, _from: Frame) {}

    /// Whether nothing can sound until someone asks for it anew, so that the node may sleep.
    fn is_lost(&self) -> bool {
        false
    }

    /// Says that `frames` frames of a block were silent for want of pages.
    fn missed(&mut self, _frames: usize) {}

    /// Whether, under `transport` and the value of generation `value`, the node has what it is
    /// prepared with: stopped, what a play from there reads first; rolling, the frames composed
    /// ahead, which `starved` says are not all there.
    fn ready(
        &mut self,
        _transport: &Transport,
        _value: u64,
        _stopped: bool,
        _starved: bool,
    ) -> bool {
        true
    }

    /// The output frames before a clip may sound that a node has to be called again: those it
    /// composes ahead, or what whoever loads for it looks ahead.
    fn lead(&self) -> u64 {
        AHEAD as u64
    }

    /// Says that the block ended before the output frame `next`.
    fn emitted(&mut self, _next: Frame) {}

    /// Whether something waits to be drained: a node that reported idle wakes for it.
    fn arrived(&mut self) -> bool;

    /// Whether all that a priming at the source position `first` reads is there, at `rate` source
    /// frames a frame.
    #[cfg(feature = "fft")]
    fn has(&mut self, _clip: &PreparedConfig<F, Self::Audio>, _first: i128, _rate: f64) -> bool {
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
pub(crate) struct Memory;

impl Drain for Memory {
    fn drain(&mut self) {}
}

impl<F: Float + SamplePoint<F>> Material<F> for Memory {
    type Audio = LoadedAudio<F>;

    fn arrived(&mut self) -> bool {
        false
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
pub(crate) struct Paged<F: ClipFloat> {
    pub(crate) pages: Pages<F>,
    /// One past the output frame the node is at, or 0 before its first block: what the work
    /// plans from while the transport rolls.
    pub(crate) at: GaugeWriter<u64>,
    /// The frames of a page.
    pub(crate) page: usize,
    /// The output frames the work plans ahead of [`at`](Self::at): a node that sleeps is
    /// called again this long before its clip may sound, so that its pages are asked for in
    /// time.
    pub(crate) window: u64,
    pub(crate) missing: CounterWriter<Samples>,
    /// Who to tell of missing frames: the node's work.
    pub(crate) notify: Option<Notifier>,
    pub(crate) state: Arc<StreamState>,
    /// The work itself, for a node that reads for itself.
    pub(crate) work: Option<Box<ClipWork<F>>>,
    /// What the work says a stopped transport needs loaded.
    pub(crate) needed: Reader<Option<StoppedNeeds>>,
}

impl<F: ClipFloat> Paged<F> {
    fn wake(&self) {
        if let Some(notifier) = &self.notify
            && !self.state.is_failed()
        {
            notifier.notify();
        }
    }
}

impl<F: ClipFloat> Drain for Paged<F> {
    fn drain(&mut self) {
        self.pages.drain();
    }
}

impl<F: ClipFloat> Material<F> for Paged<F> {
    type Audio = LoadedAudio<F>;

    fn mark(&mut self, clip: &PreparedConfig<F, LoadedAudio<F>>, states: &mut [State]) {
        let page = self.page;
        let pages = &self.pages;
        let there = |from: i128, to: i128, step: f64| {
            // The windows of a vocoder read about the path, not on it alone.
            let about = clip.vocoder_read_range.map_or(0, |read_range| {
                read_range.frames_each_side(step / ReadPosition::COUNTS_PER_FRAME)
            });
            let path = PlaybackPosition::new(from.min(to) - about)
                ..=PlaybackPosition::new(from.max(to) + about);
            let spans =
                clip.reader_to_file_end
                    .touched(path, clip.interpolation(), path_rate(step));
            spans
                .as_slice()
                .iter()
                .all(|span| present(pages.slots(), page, span))
        };
        // In one go first, which is all a clip with its pages in asks for.
        let whole = states
            .iter()
            .filter(|state| state.sounds)
            .map(|state| (state.position, state.run_on(AHEAD), state.step.abs()))
            .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1), a.2.max(b.2)));
        if whole.is_none_or(|(from, to, step)| there(from, to, step)) {
            return;
        }
        for state in states.iter_mut().filter(|state| state.sounds) {
            if !there(state.position, state.run_on(AHEAD), state.step) {
                state.sounds = false;
                state.absent = true;
            }
        }
    }

    fn lead(&self) -> u64 {
        self.window
    }

    #[cfg(feature = "fft")]
    fn has(&mut self, clip: &PreparedConfig<F, LoadedAudio<F>>, first: i128, rate: f64) -> bool {
        let Some(read_range) = clip.vocoder_read_range else {
            return true;
        };
        let path = PlaybackPosition::new(first - read_range.frames_before(rate))
            ..=PlaybackPosition::new(first + read_range.frames_after(rate));
        let step = path_rate(rate * ReadPosition::COUNTS_PER_FRAME);
        let spans = clip
            .reader_to_file_end
            .touched(path, clip.interpolation(), step);
        let page = self.page;
        spans
            .as_slice()
            .iter()
            .all(|span| present(self.pages.slots(), page, span))
    }

    fn is_lost(&self) -> bool {
        self.state.is_silent_until_retry()
    }

    fn ready(&mut self, transport: &Transport, value: u64, stopped: bool, starved: bool) -> bool {
        if !stopped {
            return !starved;
        }
        let (page, pages) = (self.page, &self.pages);
        let needed = self.needed.lend();
        needed
            .as_ref()
            // The list of this transport and this value, not of ones before them.
            .filter(|needed| {
                needed.value == value
                    && (std::ptr::eq(&*needed.transport, transport)
                        || *needed.transport == *transport)
            })
            .is_some_and(|needed| {
                needed
                    .spans
                    .iter()
                    .all(|span| present(pages.slots(), page, span))
            })
    }

    fn load(&mut self, from: Frame) {
        if let Some(mut work) = self.work.take() {
            work.read_all_needed(from, || self.drain());
            self.work = Some(work);
        }
    }

    fn missed(&mut self, frames: usize) {
        self.missing.add(Samples::new(frames));
        self.wake();
    }

    fn emitted(&mut self, next: Frame) {
        self.at.set(next.get().saturating_add(1));
    }

    fn arrived(&mut self) -> bool {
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
fn present<F: Float>(slots: &Slots<F>, page: usize, span: &Range<Samples>) -> bool {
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
