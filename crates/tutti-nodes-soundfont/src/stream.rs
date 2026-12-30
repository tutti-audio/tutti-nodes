//! The processor's side of the streaming of banks: what a voice states of where it reads, the
//! pages its voices read.

use core::num::NonZeroUsize;

use bytemuck::{Pod, Zeroable};
use tutti_graph_node::ErrorReporter;
use tutti_graph_node::tutti_rt_notify::Notifier;
use tutti_nodes_instrument::{InstrumentVoice, VoiceFeed};
use tutti_nodes_stream::take_unreported_error;
use tutti_soundfont::{Playhead, ReaderState, Window};
use tutti_stream::{VoiceFeeder, VoiceFillProgress, VoicePages};
use tutti_units::{Amplitude, SampleRate};

use crate::source::BankSource;
use crate::voice::SoundFontVoice;

/// The frames an offline render gives its voices between two readings of the files: under the
/// shortest head.
const OFFLINE_FRAMES: NonZeroUsize = NonZeroUsize::new(64).unwrap();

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

/// The feeder's voices for an instrument of `polyphony`: two a voice, for a linked pair.
pub(crate) fn feeder_voices(polyphony: NonZeroUsize) -> usize {
    polyphony.get().saturating_mul(2)
}

/// Where a processor's pages are read.
pub(crate) enum Reader {
    /// By the node's work, which this wakes.
    BackgroundWork(Notifier),
    /// By the processor itself, in an offline render, before each piece it renders.
    /// It reports a file that fails, as there is no work to.
    Offline(Box<VoiceFeeder<BankSource>>, ErrorReporter),
}

/// States what each of the two samples of `voice` reads: where it has given a frame of a paged
/// sample, where it is.
fn state_playheads(pages: &mut VoicePages<Reading>, voice: &SoundFontVoice) {
    let heads = voice.playheads();
    for (part, head) in heads.into_iter().enumerate() {
        let reading = head.map(|head| Reading::new(head, voice.sounding(), voice.output_rate()));
        pages.state(2 * voice.fed_as() + part, reading);
    }
}

/// The processor's side of the pages.
pub(crate) struct Paging {
    pages: Box<VoicePages<Reading>>,
    reader: Reader,
    /// Whether the report being made has named each voice.
    reported: Box<[bool]>,
}

impl Paging {
    pub(crate) fn new(pages: VoicePages<Reading>, reader: Reader, polyphony: NonZeroUsize) -> Self {
        Self {
            pages: Box::new(pages),
            reader,
            reported: vec![false; polyphony.get()].into(),
        }
    }

    /// Wakes the work where the block sent it something.
    pub(crate) fn wake_reader(&mut self) {
        if let Reader::BackgroundWork(notifier) = &self.reader
            && self.pages.take_wake_request()
        {
            notifier.notify();
        }
    }

    /// Starts the report of a block's sounding voices.
    pub(crate) fn start_report(&mut self) {
        self.reported.fill(false);
    }

    /// States what the sounding `voice` reads.
    pub(crate) fn report_voice(&mut self, voice: &SoundFontVoice) {
        if let Some(reported) = self.reported.get_mut(voice.fed_as()) {
            *reported = true;
        }
        state_playheads(&mut self.pages, voice);
    }

    /// States that the voices [`report_voice`](Self::report_voice) did not name read nothing.
    pub(crate) fn finish_report(&mut self) {
        for (number, &reported) in self.reported.iter().enumerate() {
            if !reported {
                self.pages.state(2 * number, None);
                self.pages.state(2 * number + 1, None);
            }
        }
    }

    /// Whether pages have arrived that the node has not put in its windows.
    pub(crate) fn has_swaps(&mut self) -> bool {
        self.pages.has_swaps()
    }
}

impl VoiceFeed<SoundFontVoice> for Paging {
    fn max_frames(&self) -> Option<NonZeroUsize> {
        // A note starts inside a span, so an offline render reads between pieces whatever
        // sounds now.
        matches!(self.reader, Reader::Offline(..)).then_some(OFFLINE_FRAMES)
    }

    fn before_render(&mut self, voices: &mut dyn Iterator<Item = &mut SoundFontVoice>) {
        let pages = &mut self.pages;
        let Reader::Offline(feeder, errors) = &mut self.reader else {
            pages.install();
            return;
        };
        for voice in voices {
            if voice.is_at_rest() {
                pages.state(2 * voice.fed_as(), None);
                pages.state(2 * voice.fed_as() + 1, None);
            } else {
                state_playheads(pages, voice);
            }
        }
        // Each step sends a page, or waits for the answers installed after it.
        let steps = pages.voices().saturating_mul(2 * Window::SLOTS);
        for _ in 0..steps {
            let filled = feeder.fill();
            pages.install();
            if matches!(filled, Ok(VoiceFillProgress::Complete { .. }) | Err(_)) {
                break;
            }
        }
        while let Some(error) = take_unreported_error(feeder) {
            errors.report(error);
        }
    }

    fn render_voice(
        &mut self,
        voice: &mut SoundFontVoice,
        render: &mut dyn FnMut(&mut SoundFontVoice),
    ) {
        let first = 2 * voice.fed_as();
        for (part, window) in voice.windows().iter_mut().enumerate() {
            self.pages.swap_window(first + part, window);
        }
        render(voice);
        for (part, window) in voice.windows().iter_mut().enumerate() {
            self.pages.swap_window(first + part, window);
        }
    }
}
