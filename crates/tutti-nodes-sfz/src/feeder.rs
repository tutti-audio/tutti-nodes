//! The feeder of a node's streamed instruments: the [`VoiceSource`] it reads them by, and
//! [`SfzFeeder`].

use core::fmt;
use core::num::NonZeroUsize;
use core::ops::Range;
use core::sync::atomic::{AtomicU64, Ordering};
use std::borrow::Cow;
use std::sync::Arc;

use tutti_buffers::{Float, SampleFormat};
use tutti_nodes_stream::tutti_dsp_paging::WindowFilling;
use tutti_nodes_stream::{
    Fault, FeedError, SourcePanicked, VoiceFeeder, VoiceFilled, VoicePages, VoiceSource,
};
use tutti_rt_lock::Mutex;
use tutti_sfz::{
    Bank, OpenSampleError, PagedSample, Playhead, ReadRate, ReadSeek, SampleFile, SampleId,
    StreamSettings, TouchedSpans,
};
use tutti_sfz_file::{RegionIndex, Text};
use tutti_units::{Amplitude, Samples, Seconds};

use crate::load::LoadedSfz;
use crate::stream::Reading;

/// What a feeder reads of an instrument, whatever float it plays in.
pub(crate) trait Instrument: Send + Sync {
    fn bank(&self) -> &Bank;

    /// The region at `number`.
    fn region(&self, number: usize) -> Option<RegionIndex>;

    /// [`SincTables::upcoming`](tutti_sfz::SincTables::upcoming) of its own bank.
    fn upcoming(&self, head: &Playhead, ahead: Samples) -> Option<Upcoming>;
}

/// The frames a voice reads next, and those it would read turned.
pub(crate) type Upcoming = (TouchedSpans, Option<TouchedSpans>);

impl<F: Float> Instrument for LoadedSfz<F> {
    fn bank(&self) -> &Bank {
        &self.bank
    }

    fn region(&self, number: usize) -> Option<RegionIndex> {
        self.regions.get(number).copied()
    }

    fn upcoming(&self, head: &Playhead, ahead: Samples) -> Option<Upcoming> {
        self.sinc.upcoming(&self.bank, head, ahead)
    }
}

/// The instruments a node's voices may read, as its handle has them.
pub(crate) struct Instruments {
    list: Mutex<Vec<Arc<dyn Instrument>>>,
    /// Moves when the list does.
    changes: AtomicU64,
}

impl Instruments {
    pub(crate) fn new(first: Arc<dyn Instrument>) -> Arc<Self> {
        Arc::new(Self {
            list: Mutex::new(vec![first]),
            changes: AtomicU64::new(1),
        })
    }

    /// Changes the list, on the control side.
    pub(crate) fn change(&self, change: impl FnOnce(&mut Vec<Arc<dyn Instrument>>)) {
        let mut list = self.list.lock();
        change(&mut list);
        self.changes.fetch_add(1, Ordering::Release);
    }
}

/// The source of a node's feeder: the files of the instruments the node may play.
pub(crate) struct SfzSource {
    instruments: Arc<Instruments>,
    /// The list as last taken.
    list: Vec<Arc<dyn Instrument>>,
    seen: u64,
}

impl SfzSource {
    fn new(instruments: Arc<Instruments>) -> Self {
        Self {
            instruments,
            list: Vec::new(),
            seen: 0,
        }
    }

    fn find(&self, instrument: u64) -> Option<&dyn Instrument> {
        self.list
            .iter()
            .find(|loaded| loaded.bank().instrument() == instrument)
            .map(Arc::as_ref)
    }

    fn settings(&self) -> impl Iterator<Item = StreamSettings> + '_ {
        self.list
            .iter()
            .filter_map(|loaded| loaded.bank().stream_settings())
    }
}

impl VoiceSource for SfzSource {
    type Voice = Reading;
    type File = SampleFile<Box<dyn ReadSeek>>;
    type Name = Text;
    type Error = OpenSampleError;

    fn refresh(&mut self) -> bool {
        let changes = self.instruments.changes.load(Ordering::Acquire);
        if changes == self.seen {
            return false;
        }
        let list = self.instruments.list.lock();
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
        // The newest instrument's.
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
        let Some(loaded) = self.find(voice.instrument) else {
            return;
        };
        let Some(region) = loaded.region(voice.region as usize) else {
            return;
        };
        let Some(settings) = loaded.bank().stream_settings() else {
            return;
        };
        // `as` saturates, so a lead too long to count asks for all a voice reads.
        let ahead = (leads * settings.lead.get().get() * voice.output_rate).ceil() as usize;
        let head = Playhead {
            sample,
            region,
            reader: voice.reader,
            rate: ReadRate::clamped(voice.rate),
        };
        let Some((next, turned)) = loaded.upcoming(&head, Samples::new(ahead)) else {
            return;
        };
        spans.extend_from_slice(next.as_slice());
        if let Some(turned) = turned {
            spans.extend_from_slice(turned.as_slice());
        }
    }

    fn paged(&self, sample: SampleId) -> Option<PagedSample<'_>> {
        self.find(sample.instrument)?.bank().paged_sample(sample)
    }

    fn name(&self, sample: SampleId) -> Option<Text> {
        self.find(sample.instrument)?
            .bank()
            .sample_path(sample)
            .cloned()
    }

    fn name_text(name: &Text) -> Cow<'_, str> {
        name.to_string_lossy()
    }

    fn open(&self, sample: SampleId) -> Result<(Self::File, SampleFormat), OpenSampleError> {
        let loaded = self.find(sample.instrument);
        let file = loaded
            .ok_or(OpenSampleError::NotPaged)?
            .bank()
            .open_sample(sample)?;
        let format = file.format();
        Ok((file, format))
    }

    fn read(
        file: &mut Self::File,
        from: Samples,
        page: &mut WindowFilling<'_>,
    ) -> Result<Samples, OpenSampleError> {
        Ok(file.fill(from, page)?)
    }
}

/// The reader of a streamed instrument's recordings from their files, while its notes play.
///
/// [`SfzHandle::feeder`](crate::SfzHandle::feeder) gives it, once. See
/// [Streaming from disk](crate#streaming-from-disk) for an example.
///
/// Run it off the audio thread, on a thread of its own or one it shares; it starts none. Each
/// [`fill`](Self::fill) is one bounded step, at most one page (a piece of a recording) read.
///
/// Without it a note of a streamed recording sounds what is in memory and then silence, counted in
/// [`SfzReadings::missing`](crate::SfzReadings::missing). It follows the instruments its handle
/// sets. It may move between threads.
pub struct SfzFeeder {
    feeder: VoiceFeeder<SfzSource>,
}

impl fmt::Debug for SfzFeeder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.feeder.fmt(f)
    }
}

impl SfzFeeder {
    /// A feeder of `voices` voices over `instruments`, and the node's side of it.
    pub(crate) fn pair(
        instruments: &Arc<Instruments>,
        voices: usize,
    ) -> (Self, VoicePages<Reading>) {
        let source = SfzSource::new(Arc::clone(instruments));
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

    /// Returns the sample files that failed, each with the path the instrument names it by and how
    /// it failed.
    ///
    /// A voice that reads one plays what was loaded of it and then silence. The others are not
    /// touched.
    pub fn faults(&self) -> impl Iterator<Item = (&Text, &Fault<OpenSampleError>)> {
        self.feeder.faults()
    }

    /// Forgets the faults, so that the next steps open those files again.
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
    /// This is beside what the banks keep in memory
    /// ([`Bank::resident_bytes`](tutti_sfz::Bank::resident_bytes)).
    #[must_use]
    pub fn page_bytes(&self) -> usize {
        self.feeder.page_bytes()
    }
}
