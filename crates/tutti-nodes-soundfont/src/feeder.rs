//! The feeder of a node's streamed banks: the [`VoiceSource`] it reads them by, and
//! [`SoundFontFeeder`].

use core::fmt;
use core::num::NonZeroUsize;
use core::ops::Range;
use core::sync::atomic::{AtomicU64, Ordering};
use std::borrow::Cow;
use std::sync::Arc;

use tutti_buffers::SampleFormat;
use tutti_nodes_stream::tutti_dsp_paging::WindowFilling;
use tutti_nodes_stream::{
    Fault, FeedError, SourcePanicked, VoiceFeeder, VoiceFilled, VoicePages, VoiceSource,
};
use tutti_rt_lock::Mutex;
use tutti_soundfont::{
    Bank, OpenSampleError, PagedSample, Playhead, ReadRate, SampleFile, SampleId, StreamSettings,
};
use tutti_soundfont_file::Name;
use tutti_units::{Amplitude, Samples, Seconds};

use crate::stream::Reading;

/// The streamed banks a node's voices may read, as its handle has them.
#[derive(Debug)]
pub(crate) struct Banks {
    list: Mutex<Vec<Arc<Bank>>>,
    /// Moves when the list does.
    changes: AtomicU64,
}

impl Banks {
    pub(crate) fn new(first: Arc<Bank>) -> Arc<Self> {
        Arc::new(Self {
            list: Mutex::new(first.stream_settings().map(|_| first).into_iter().collect()),
            changes: AtomicU64::new(1),
        })
    }

    /// Changes the list, on the control side.
    pub(crate) fn change(&self, change: impl FnOnce(&mut Vec<Arc<Bank>>)) {
        let mut list = self.list.lock();
        change(&mut list);
        self.changes.fetch_add(1, Ordering::Release);
    }
}

/// The source of a node's feeder: the files of the banks the node may play.
pub(crate) struct BankSource {
    banks: Arc<Banks>,
    /// The list as last taken.
    list: Vec<Arc<Bank>>,
    seen: u64,
}

impl BankSource {
    fn find(&self, instrument: u64) -> Option<&Bank> {
        self.list
            .iter()
            .find(|bank| bank.instrument() == instrument)
            .map(Arc::as_ref)
    }

    fn settings(&self) -> impl Iterator<Item = StreamSettings> + '_ {
        self.list.iter().filter_map(|bank| bank.stream_settings())
    }
}

impl VoiceSource for BankSource {
    type Voice = Reading;
    type File = SampleFile;
    type Name = Name;
    type Error = OpenSampleError;

    fn refresh(&mut self) -> bool {
        let changes = self.banks.changes.load(Ordering::Acquire);
        if changes == self.seen {
            return false;
        }
        let list = self.banks.list.lock();
        self.list.clone_from(&list);
        self.seen = changes;
        true
    }

    fn lead(&self) -> Seconds {
        let leads = self.settings().map(|settings| settings.lead.get());
        leads
            .min_by(|a, b| a.get().total_cmp(&b.get()))
            .unwrap_or_else(|| StreamSettings::default().lead.get())
    }

    fn open_files(&self) -> NonZeroUsize {
        // The newest bank's.
        self.settings().last().unwrap_or_default().open_files
    }

    fn sample(&self, voice: &Reading) -> Option<SampleId> {
        (voice.reads != 0).then_some(SampleId {
            instrument: voice.instrument,
            sample: voice.sample,
        })
    }

    fn level(&self, voice: &Reading) -> Amplitude {
        Amplitude::clamped(f64::from(voice.level))
    }

    fn upcoming(&self, voice: &Reading, leads: f64, spans: &mut Vec<Range<Samples>>) {
        let Some(sample) = self.sample(voice) else {
            return;
        };
        let Some(bank) = self.find(voice.instrument) else {
            return;
        };
        let Some(settings) = bank.stream_settings() else {
            return;
        };
        // `as` saturates, so a lead too long to count asks for all a voice reads.
        let ahead = (leads * settings.lead.get().get() * voice.output_rate).ceil() as usize;
        let head = Playhead {
            sample,
            reader: voice.reader,
            rate: ReadRate::clamped(voice.rate),
        };
        if let Some(next) = bank.upcoming(&head, Samples::new(ahead)) {
            spans.extend_from_slice(next.as_slice());
        }
    }

    fn paged(&self, sample: SampleId) -> Option<PagedSample<'_>> {
        self.find(sample.instrument)?.paged_sample(sample)
    }

    fn name(&self, sample: SampleId) -> Option<Name> {
        self.find(sample.instrument)?.sample_name(sample).cloned()
    }

    fn name_text(name: &Name) -> Cow<'_, str> {
        name.as_text().to_string_lossy()
    }

    fn open(&self, sample: SampleId) -> Result<(SampleFile, SampleFormat), OpenSampleError> {
        let bank = self.find(sample.instrument);
        let file = bank.ok_or(OpenSampleError::NotPaged)?.open_sample(sample)?;
        let format = file.format();
        Ok((file, format))
    }

    fn read(
        file: &mut SampleFile,
        from: Samples,
        page: &mut WindowFilling<'_>,
    ) -> Result<Samples, OpenSampleError> {
        file.fill(from, page)
    }
}

/// The reader of a streamed bank's samples from its file, while its notes play.
///
/// [`SoundFontHandle::feeder`](crate::SoundFontHandle::feeder) gives it, once. See
/// [Streaming from disk](crate#streaming-from-disk) for an example.
///
/// Run it off the audio thread, on a thread of its own or one it shares; it starts none. Each
/// [`fill`](Self::fill) is one bounded step, at most one page (a piece of a sample) read.
///
/// Without it a note of a streamed sample sounds what is in memory and then silence, counted in
/// [`InstrumentReadings::missing`](tutti_nodes_instrument::InstrumentReadings::missing). It follows
/// the banks its handle sets. It may move between threads.
pub struct SoundFontFeeder {
    feeder: VoiceFeeder<BankSource>,
}

impl fmt::Debug for SoundFontFeeder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.feeder.fmt(f)
    }
}

impl SoundFontFeeder {
    /// A feeder of `voices` voices over `banks`, and the node's side of it. A voice of the node
    /// is two of them, one for each sample of a linked pair.
    pub(crate) fn pair(banks: &Arc<Banks>, voices: usize) -> (Self, VoicePages<Reading>) {
        let source = BankSource {
            banks: Arc::clone(banks),
            list: Vec::new(),
            seen: 0,
        };
        let (feeder, pages) = VoiceFeeder::new(source, voices);
        (Self { feeder }, pages)
    }

    /// Reads and sends at most one page, for the voice that would run short first.
    ///
    /// See [`VoiceFeeder::fill`], and [Streaming from disk](crate#streaming-from-disk) for an
    /// example.
    ///
    /// # Errors
    ///
    /// Returns [`FeedError::Detached`] once the node is gone.
    pub fn fill(&mut self) -> Result<VoiceFilled, FeedError> {
        self.feeder.fill()
    }

    /// Returns the samples whose reading failed, each with its name in the bank and how it failed.
    ///
    /// A voice that reads one plays what was loaded of it and then silence. The others are not
    /// touched.
    pub fn faults(&self) -> impl Iterator<Item = (&Name, &Fault<OpenSampleError>)> {
        self.feeder.faults()
    }

    /// Forgets the faults, so that the next steps open those samples again.
    ///
    /// See [Streaming from disk](crate#streaming-from-disk) for the feeder in use.
    ///
    /// # Errors
    ///
    /// As [`VoiceFeeder::retry`].
    pub fn retry(&mut self) -> Result<(), SourcePanicked> {
        self.feeder.retry()
    }

    /// Returns the bytes of the page buffers alive now.
    ///
    /// This is beside what the banks keep in memory ([`Bank::resident_bytes`]).
    #[must_use]
    pub fn page_bytes(&self) -> usize {
        self.feeder.page_bytes()
    }
}
