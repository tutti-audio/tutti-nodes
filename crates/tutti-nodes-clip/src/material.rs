//! What a clip's processor reads frames from: audio in memory, or the pages of a source.
//!
//! Both are read by the same [`read_along`](SampleReader::read_along) through the same processor,
//! so a clip over pages with every page in renders what a clip over memory renders.

use crate::value::ClipAudio;
use tutti_buffers::{Float, PlanesMut};
use tutti_dsp_sample::{Interpolation, PlaybackPosition, SamplePoint, SampleReader};
use tutti_nodes_stream::Pages;
use tutti_rt_metrics::GaugeWriter;
use tutti_rt_slot::SlotReceiver;
use tutti_units::Frame;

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
    borrow: impl FnOnce() -> T,
) -> T {
    arrivals.drain();
    borrow()
}

/// Where a processor reads a clip's frames from.
pub(crate) trait Material<F: Float>: Drain + Send + 'static {
    /// The audio a value of the clip holds.
    type Audio: Send + Sync + 'static;

    /// Says that the block ended before the output frame `next`.
    fn emitted(&mut self, _next: Frame) {}

    /// Whether something waits to be drained: a node that reported idle wakes for it.
    fn arrived(&mut self) -> bool;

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
    type Audio = ClipAudio<F>;

    fn arrived(&mut self) -> bool {
        false
    }

    fn read_along(
        &mut self,
        audio: &ClipAudio<F>,
        reader: &SampleReader,
        interpolation: Interpolation<'_, F>,
        positions: &[PlaybackPosition],
        out: &mut PlanesMut<'_, F>,
        missing: &mut [bool],
    ) -> bool {
        audio
            .read_along(reader, interpolation, positions, out, missing)
            .is_ok()
    }
}

/// The pages of a source, which the node lends for as long as the processor lives.
pub(crate) struct Paged<F: Float> {
    pub(crate) pages: SlotReceiver<Pages<F>>,
    /// One past the output frame the node is at, or 0 before its first block: what the feeder
    /// plans from while the transport rolls.
    pub(crate) at: GaugeWriter<u64>,
}

impl<F: Float> Paged<F> {
    fn pages(&mut self) -> Option<&mut Pages<F>> {
        // The node sends the pages once, before the processor exists, and takes none back.
        self.pages.receive(|_| {}, |_, _| {})
    }
}

impl<F: Float> Drain for Paged<F> {
    fn drain(&mut self) {
        if let Some(pages) = self.pages() {
            pages.drain();
        }
    }
}

impl<F: Float + SamplePoint<F>> Material<F> for Paged<F> {
    type Audio = crate::Streamed;

    fn emitted(&mut self, next: Frame) {
        self.at.set(next.get().saturating_add(1));
    }

    fn arrived(&mut self) -> bool {
        self.pages().is_some_and(|pages| pages.has_swaps())
    }

    fn read_along(
        &mut self,
        _: &crate::Streamed,
        reader: &SampleReader,
        interpolation: Interpolation<'_, F>,
        positions: &[PlaybackPosition],
        out: &mut PlanesMut<'_, F>,
        missing: &mut [bool],
    ) -> bool {
        self.pages().is_some_and(|pages| {
            reader
                .read_along(pages.slots(), interpolation, positions, out, missing)
                .is_ok()
        })
    }
}

#[cfg(test)]
mod tests;
