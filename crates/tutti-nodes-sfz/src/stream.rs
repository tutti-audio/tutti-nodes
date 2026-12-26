//! The node's and the handle's sides of the streaming of samples: what a voice states of where
//! it reads, and the pages a processor's voices read. Without a `decode-*` feature there is no
//! file to stream, and every voice has the one bare window.

use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use tutti_buffers::Float;
use tutti_graph_node::PrepareError;
#[cfg(streams)]
use tutti_nodes_control::Handoff;
#[cfg(streams)]
use tutti_nodes_stream::VoiceFilled;
use tutti_nodes_stream::VoicePages;
#[cfg(streams)]
use tutti_rt_slot::SlotReceiver;
use tutti_sfz::{Bank, Playhead, ReaderState, Window};
use tutti_units::{Amplitude, SampleRate};

#[cfg(streams)]
use crate::feeder::{Instruments, SfzFeeder};
use crate::load::LoadedSfz;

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
    #[cfg(streams)]
    return bank.stream_settings().is_some();
    #[cfg(not(streams))]
    {
        let _ = bank;
        false
    }
}

/// The node's side of its feeder.
pub(crate) struct NodeStream {
    /// The instruments the voices may read.
    #[cfg(streams)]
    instruments: Arc<Instruments>,
    /// The pages of the app's feeder, which a live processor is lent.
    #[cfg(streams)]
    pages: Handoff<VoicePages<Reading>>,
}

/// The handle's side.
pub(crate) struct HandleStream {
    /// The instruments the voices may read.
    #[cfg(streams)]
    instruments: Arc<Instruments>,
    /// Until it is taken.
    #[cfg(streams)]
    pub(crate) feeder: Option<SfzFeeder>,
}

/// The two sides, for a node of `voices` voices that plays `first`.
pub(crate) fn sides<F: Float>(
    first: &Arc<LoadedSfz<F>>,
    voices: usize,
) -> (NodeStream, HandleStream) {
    #[cfg(streams)]
    {
        let instruments = Instruments::new(Arc::<LoadedSfz<F>>::clone(first));
        let (feeder, pages) = SfzFeeder::pair(&instruments, voices);
        (
            NodeStream {
                instruments: Arc::clone(&instruments),
                pages: Handoff::new(pages),
            },
            HandleStream {
                instruments,
                feeder: Some(feeder),
            },
        )
    }
    #[cfg(not(streams))]
    {
        let _ = (first, voices);
        (NodeStream {}, HandleStream {})
    }
}

impl HandleStream {
    /// The voices may read `loaded` too.
    pub(crate) fn add<F: Float>(&self, loaded: &Arc<LoadedSfz<F>>) {
        #[cfg(streams)]
        self.instruments
            .change(|list| list.push(Arc::<LoadedSfz<F>>::clone(loaded)));
        #[cfg(not(streams))]
        let _ = loaded;
    }

    /// The voices may read `all` and no others.
    pub(crate) fn keep<'a, F: Float>(&self, all: impl Iterator<Item = &'a Arc<LoadedSfz<F>>>) {
        #[cfg(streams)]
        self.instruments.change(|list| {
            list.clear();
            list.extend(all.map(|loaded| Arc::<LoadedSfz<F>>::clone(loaded) as _));
        });
        #[cfg(not(streams))]
        let _ = all;
    }
}

impl NodeStream {
    /// The pages of a processor of `voices` voices: offline, of a feeder it runs itself.
    pub(crate) fn paging(&mut self, offline: bool, voices: usize) -> Result<Paging, PrepareError> {
        #[cfg(streams)]
        {
            if offline {
                let (feeder, pages) = SfzFeeder::pair(&self.instruments, voices);
                return Ok(Paging::Offline {
                    feeder: Box::new(feeder),
                    pages: Box::new(pages),
                });
            }
            let lent = self.pages.lend(|_| {});
            let lent = lent.map_err(|e| PrepareError::Failed(Box::new(e)))?;
            Ok(Paging::Live(Box::new(lent)))
        }
        #[cfg(not(streams))]
        {
            let _ = (offline, voices);
            Ok(Paging::Whole)
        }
    }
}

/// Where a processor's pages are.
pub(crate) enum Paging {
    /// The app runs the feeder, and the pages are lent to the processor.
    #[cfg(streams)]
    Live(Box<SlotReceiver<VoicePages<Reading>>>),
    /// An offline render runs a feeder of its own, before each piece it renders.
    #[cfg(streams)]
    Offline {
        feeder: Box<SfzFeeder>,
        pages: Box<VoicePages<Reading>>,
    },
    /// Nothing is streamed.
    #[cfg(not(streams))]
    Whole,
}

impl Paging {
    /// The pages, which a live processor has from its first call on.
    pub(crate) fn pages(&mut self) -> Option<&mut VoicePages<Reading>> {
        match self {
            // The node sends them once, before the processor exists, and takes none back.
            #[cfg(streams)]
            Self::Live(slot) => slot.receive(|_| {}, |_, _| {}),
            #[cfg(streams)]
            Self::Offline { pages, .. } => Some(pages),
            #[cfg(not(streams))]
            Self::Whole => None,
        }
    }

    /// The window of the voice at `voice`, `bare` while there are no pages.
    pub(crate) fn window<'a>(&'a mut self, voice: usize, bare: &'a Window) -> &'a Window {
        match self.pages() {
            Some(pages) => pages.window(voice),
            None => bare,
        }
    }

    /// Puts the pages that have arrived into their windows.
    pub(crate) fn install(&mut self) {
        if let Some(pages) = self.pages() {
            pages.install();
        }
    }

    /// Whether the processor runs the feeder itself.
    pub(crate) fn reads_for_itself(&self) -> bool {
        match self {
            #[cfg(streams)]
            Self::Offline { .. } => true,
            _ => false,
        }
    }

    /// Where it does, runs it until what the voices have stated is read.
    pub(crate) fn read(&mut self) {
        #[cfg(streams)]
        if let Self::Offline { feeder, pages } = self {
            // Each step sends a page, or waits for the answers installed after it.
            let steps = pages.voices().saturating_mul(2 * Window::SLOTS);
            for _ in 0..steps {
                let filled = feeder.fill();
                pages.install();
                if matches!(filled, Ok(VoiceFilled::Ready { .. }) | Err(_)) {
                    break;
                }
            }
        }
    }
}
