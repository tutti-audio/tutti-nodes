//! The processor's side of the streaming of samples: what a voice states of where it reads, the
//! pages its voices read, and what the node, its work and its controls share.

use bytemuck::{Pod, Zeroable};
use tutti_buffers::Float;
use tutti_graph_node::ErrorReporter;
use tutti_graph_node::tutti_rt_notify::Notifier;
use tutti_nodes_stream::take_unreported_error;
use tutti_sfz::{Bank, Playhead, ReaderState, Window};
use tutti_stream::{VoiceFeeder, VoiceFillProgress, VoicePages};
use tutti_units::{Amplitude, SampleRate};

use crate::source::SfzSource;

/// What a sounding voice states at the end of a block, all zeros for none.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct Reading {
    pub(crate) instrument: u64,
    pub(crate) reader: ReaderState,
    /// Frames of the file for one of the output.
    pub(crate) rate: f64,
    pub(crate) output_rate: f64,
    pub(crate) sample: u32,
    pub(crate) region: u32,
    pub(crate) level: f32,
    /// 1 where a voice reads.
    pub(crate) reads: u32,
}

impl Reading {
    pub(crate) fn new(head: Playhead, level: Amplitude, output_rate: SampleRate) -> Self {
        Self {
            instrument: head.sample.instrument,
            reader: head.reader,
            rate: head.rate.get(),
            output_rate: output_rate.get(),
            sample: head.sample.sample,
            // A region's number is a `u32`.
            region: usize::from(head.region) as u32,
            level: level.get() as f32,
            reads: 1,
        }
    }
}

/// Whether the samples of `bank` are streamed, whole or in part.
pub(crate) fn is_streamed(bank: &Bank) -> bool {
    bank.stream_settings().is_some()
}

/// Where a processor's pages are read.
pub(crate) enum Reader<F: Float> {
    /// By the node's work, which this wakes.
    BackgroundWork(Notifier),
    /// By the processor itself, in an offline render, before each piece it renders.
    /// It reports a file that fails, as there is no work to.
    Offline(Box<VoiceFeeder<SfzSource<F>>>, ErrorReporter),
}

/// The pages of a processor, and who reads them.
pub(crate) struct Paging<F: Float> {
    pages: Box<VoicePages<Reading>>,
    reader: Reader<F>,
}

impl<F: Float> Paging<F> {
    pub(crate) fn new(pages: VoicePages<Reading>, reader: Reader<F>) -> Self {
        Self {
            pages: Box::new(pages),
            reader,
        }
    }

    pub(crate) fn pages(&mut self) -> &mut VoicePages<Reading> {
        &mut self.pages
    }

    /// The window of the voice at `voice`.
    pub(crate) fn window(&self, voice: usize) -> &Window {
        self.pages.window(voice)
    }

    /// Puts the pages that have arrived into their windows.
    pub(crate) fn install(&mut self) {
        self.pages.install();
    }

    /// Wakes the work where the block sent it something.
    pub(crate) fn wake_reader(&mut self) {
        if let Reader::BackgroundWork(notifier) = &self.reader
            && self.pages.take_wake_request()
        {
            notifier.notify();
        }
    }

    /// Whether the processor reads for itself.
    pub(crate) fn reads_for_itself(&self) -> bool {
        matches!(self.reader, Reader::Offline(..))
    }

    /// Where it does, reads until what the voices have stated is read.
    pub(crate) fn read_offline(&mut self) {
        if let Reader::Offline(feeder, errors) = &mut self.reader {
            // Each step sends a page, or waits for the answers installed after it.
            let steps = self.pages.voices().saturating_mul(2 * Window::SLOTS);
            for _ in 0..steps {
                let filled = feeder.fill();
                self.pages.install();
                if matches!(filled, Ok(VoiceFillProgress::Complete { .. }) | Err(_)) {
                    break;
                }
            }
            while let Some(error) = take_unreported_error(feeder) {
                errors.report(error);
            }
        }
    }
}
