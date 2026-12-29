//! What a node's feeder reads its pages by: the files of the banks its voices may read.

use core::num::NonZeroUsize;
use core::ops::Range;
use std::borrow::Cow;
use std::sync::Arc;

use tutti_buffers::SampleFormat;
use tutti_graph_controls::ReplacerWork;
use tutti_nodes_stream::VoiceSource;
use tutti_nodes_stream::tutti_dsp_paging::WindowFilling;
use tutti_soundfont::{
    Bank, OpenSampleError, PagedSample, Playhead, ReadRate, SampleFile, SampleId, StreamSettings,
};
use tutti_soundfont_file::Name;
use tutti_units::{Amplitude, Samples, Seconds};

use crate::stream::Reading;

/// The source of a node's feeder.
pub(crate) struct BankSource {
    /// Says which banks the node's voices may read.
    replacer: ReplacerWork<Bank>,
    /// Those the replacer keeps, as last taken, the newest last.
    banks: Vec<Arc<Bank>>,
}

impl BankSource {
    pub(crate) fn new(replacer: ReplacerWork<Bank>) -> Self {
        Self {
            replacer,
            banks: Vec::new(),
        }
    }

    fn find(&self, instrument: u64) -> Option<&Bank> {
        self.banks
            .iter()
            .find(|bank| bank.instrument() == instrument)
            .map(Arc::as_ref)
    }

    fn settings(&self) -> impl Iterator<Item = StreamSettings> + '_ {
        self.banks.iter().filter_map(|bank| bank.stream_settings())
    }
}

impl VoiceSource for BankSource {
    type Voice = Reading;
    type File = SampleFile;
    type Name = Name;
    type Error = OpenSampleError;

    /// Takes the banks the node's voices may read, as the replacer has them now: the bank of a
    /// sample a voice states is among them, since a bank is published before a voice can read it.
    fn refresh(&mut self) -> bool {
        self.replacer.update_values_in_use(&mut self.banks)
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

    fn name_to_text(name: &Name) -> Cow<'_, str> {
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
