//! The node's and the handle's sides of the streaming of banks: what a voice states of where
//! it reads, and the pages a processor's voices read.

use core::num::NonZeroUsize;
use std::sync::{Arc, Mutex, PoisonError};

use bytemuck::{Pod, Zeroable};
use tutti_graph_node::{PrepareContext, PrepareError, RenderMode};
use tutti_nodes_control::Handoff;
use tutti_nodes_instrument::{InstrumentVoice, VoiceFeed};
use tutti_nodes_stream::{VoiceFilled, VoicePages};
use tutti_rt_slot::SlotReceiver;
use tutti_soundfont::{Bank, Playhead, ReaderState, Window};
use tutti_units::{Amplitude, SampleRate};

use crate::feeder::{Banks, SoundFontFeeder};
use crate::voice::SoundFontVoice;

/// The frames an offline render gives its voices between two readings of the files: under the
/// shortest head.
const PIECE: NonZeroUsize = NonZeroUsize::new(64).unwrap();

/// What one sample of a sounding voice states at the end of a block, all zeros for none.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct Reading {
    pub(crate) instrument: u64,
    pub(crate) reader: ReaderState,
    /// Points of the sample for one frame of the output.
    pub(crate) rate: f64,
    pub(crate) output_rate: f64,
    pub(crate) sample: u32,
    pub(crate) level: f32,
    /// 1 where a voice reads.
    pub(crate) reads: u64,
}

impl Reading {
    fn new(head: Playhead, level: Amplitude, output_rate: SampleRate) -> Self {
        Self {
            instrument: head.sample.instrument,
            reader: head.reader,
            rate: head.rate.get(),
            output_rate: output_rate.get(),
            sample: head.sample.sample,
            level: level.get() as f32,
            reads: 1,
        }
    }
}

/// The node's side of its feeder.
pub(crate) struct NodeStream {
    /// The banks the voices may read.
    banks: Arc<Banks>,
    /// The pages of the app's feeder, which a live processor is lent.
    pages: Mutex<Handoff<VoicePages<Reading>>>,
}

/// The handle's side.
#[derive(Debug)]
pub(crate) struct HandleStream {
    /// The banks the voices may read.
    banks: Arc<Banks>,
    /// Until it is taken.
    pub(crate) feeder: Option<SoundFontFeeder>,
}

/// The feeder's voices for an instrument of `polyphony`: two a voice, for a linked pair.
fn feeds(polyphony: NonZeroUsize) -> usize {
    polyphony.get().saturating_mul(2)
}

/// The two sides, for a node of `polyphony` voices that plays `first`.
pub(crate) fn sides(first: &Arc<Bank>, polyphony: NonZeroUsize) -> (NodeStream, HandleStream) {
    let banks = Banks::new(Arc::clone(first));
    let (feeder, pages) = SoundFontFeeder::pair(&banks, feeds(polyphony));
    (
        NodeStream {
            banks: Arc::clone(&banks),
            pages: Mutex::new(Handoff::new(pages)),
        },
        HandleStream {
            banks,
            feeder: Some(feeder),
        },
    )
}

impl HandleStream {
    /// The voices may read `bank` too.
    pub(crate) fn add(&self, bank: &Arc<Bank>) {
        self.banks.change(|list| {
            // A bank that is whole has nothing to read.
            if bank.stream_settings().is_some()
                && !list.iter().any(|other| Arc::ptr_eq(other, bank))
            {
                list.push(Arc::clone(bank));
            }
        });
    }

    /// The voices read none of `gone`.
    pub(crate) fn remove(&self, gone: &[Arc<Bank>]) {
        if !gone.is_empty() {
            self.banks
                .change(|list| list.retain(|bank| !gone.iter().any(|g| Arc::ptr_eq(g, bank))));
        }
    }
}

impl NodeStream {
    /// What feeds a processor of `polyphony` voices: offline, a feeder it runs itself.
    pub(crate) fn feed(
        &self,
        cx: &PrepareContext<'_>,
        polyphony: NonZeroUsize,
    ) -> Result<Feed, PrepareError> {
        let paging = if cx.config().mode() == RenderMode::Offline {
            let (feeder, pages) = SoundFontFeeder::pair(&self.banks, feeds(polyphony));
            Paging::Offline {
                feeder: Box::new(feeder),
                pages: Box::new(pages),
            }
        } else {
            let mut handoff = self.pages.lock().unwrap_or_else(PoisonError::into_inner);
            let lent = handoff.lend(|_| {});
            let lent = lent.map_err(|e| PrepareError::Failed(Box::new(e)))?;
            Paging::Live(Box::new(lent))
        };
        Ok(Feed {
            paging,
            seen: vec![false; polyphony.get()].into(),
        })
    }
}

/// Where a processor's pages are.
enum Paging {
    /// The app runs the feeder, and the pages are lent to the processor.
    Live(Box<SlotReceiver<VoicePages<Reading>>>),
    /// An offline render runs a feeder of its own, before each piece it renders.
    Offline {
        feeder: Box<SoundFontFeeder>,
        pages: Box<VoicePages<Reading>>,
    },
}

impl Paging {
    /// The pages, which a live processor has from its first call on.
    fn pages(&mut self) -> Option<&mut VoicePages<Reading>> {
        match self {
            // The node sends them once, before the processor exists, and takes none back.
            Self::Live(slot) => slot.receive(|_| {}, |_, _| {}),
            Self::Offline { pages, .. } => Some(pages),
        }
    }
}

/// States what each of the two samples of `voice` reads: where it has given a frame of a paged
/// sample, where it is.
fn state(pages: &mut VoicePages<Reading>, voice: &SoundFontVoice) {
    let heads = voice.playheads();
    for (part, head) in heads.into_iter().enumerate() {
        let reading = head.map(|head| Reading::new(head, voice.sounding(), voice.output_rate()));
        pages.state(2 * voice.fed_as() + part, reading);
    }
}

/// The processor's side of the pages.
pub(crate) struct Feed {
    paging: Paging,
    /// Which voices the last report named.
    seen: Box<[bool]>,
}

impl Feed {
    /// Starts the report of a block's sounding voices.
    pub(crate) fn begin(&mut self) {
        self.seen.fill(false);
    }

    /// States what the sounding `voice` reads.
    pub(crate) fn sounds(&mut self, voice: &SoundFontVoice) {
        if let Some(seen) = self.seen.get_mut(voice.fed_as()) {
            *seen = true;
        }
        if let Some(pages) = self.paging.pages() {
            state(pages, voice);
        }
    }

    /// States that the voices [`sounds`](Self::sounds) did not name read nothing.
    pub(crate) fn end(&mut self) {
        let Some(pages) = self.paging.pages() else {
            return;
        };
        for (number, &seen) in self.seen.iter().enumerate() {
            if !seen {
                pages.state(2 * number, None);
                pages.state(2 * number + 1, None);
            }
        }
    }

    /// Whether pages have arrived that the node has not put in its windows.
    pub(crate) fn has_swaps(&mut self) -> bool {
        self.paging.pages().is_some_and(|pages| pages.has_swaps())
    }
}

impl VoiceFeed<SoundFontVoice> for Feed {
    fn piece(&self) -> Option<NonZeroUsize> {
        // A note starts inside a span, so an offline render reads between pieces whatever
        // sounds now.
        matches!(self.paging, Paging::Offline { .. }).then_some(PIECE)
    }

    fn before(&mut self, voices: &mut dyn Iterator<Item = &mut SoundFontVoice>) {
        match &mut self.paging {
            Paging::Offline { feeder, pages } => {
                for voice in voices {
                    if voice.is_at_rest() {
                        pages.state(2 * voice.fed_as(), None);
                        pages.state(2 * voice.fed_as() + 1, None);
                    } else {
                        state(pages, voice);
                    }
                }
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
            live => {
                if let Some(pages) = live.pages() {
                    pages.install();
                }
            }
        }
    }

    fn around(&mut self, voice: &mut SoundFontVoice, render: &mut dyn FnMut(&mut SoundFontVoice)) {
        let Some(pages) = self.paging.pages() else {
            render(voice);
            return;
        };
        let first = 2 * voice.fed_as();
        for (part, window) in voice.windows().iter_mut().enumerate() {
            pages.swap_window(first + part, window);
        }
        render(voice);
        for (part, window) in voice.windows().iter_mut().enumerate() {
            pages.swap_window(first + part, window);
        }
    }
}
