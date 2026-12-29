//! What a node's feeder reads its pages by: the files of the instruments its voices may read.

use core::num::NonZeroUsize;
use core::ops::Range;
use std::borrow::Cow;
use std::sync::Arc;

use tutti_buffers::{Float, SampleFormat};
use tutti_graph_controls::ReplacerWork;
use tutti_nodes_stream::VoiceSource;
use tutti_nodes_stream::tutti_dsp_paging::WindowFilling;
use tutti_sfz::{
    OpenSampleError, PagedSample, Playhead, ReadRate, ReadSeek, SampleFile, SampleId,
    StreamSettings,
};
use tutti_sfz_file::Text;
use tutti_units::{Amplitude, Samples, Seconds};

use crate::load::LoadedSfz;
use crate::stream::Reading;
use crate::version::Version;

/// The source of a node's feeder.
///
/// It keeps no list of its own that could disagree with the node's: it takes the instruments from
/// the node's replacer in each step.
pub(crate) struct SfzSource<F> {
    replacer: ReplacerWork<Version<F>>,
    /// Those the replacer keeps, as last taken, the newest last.
    instruments: Vec<Arc<Version<F>>>,
}

impl<F: Float> SfzSource<F> {
    pub(crate) fn new(replacer: ReplacerWork<Version<F>>) -> Self {
        Self {
            replacer,
            instruments: Vec::new(),
        }
    }

    fn find(&self, instrument: u64) -> Option<&LoadedSfz<F>> {
        self.instruments
            .iter()
            .map(|version| &*version.loaded)
            .find(|loaded| loaded.bank.instrument() == instrument)
    }

    fn settings(&self) -> impl Iterator<Item = StreamSettings> + '_ {
        self.instruments
            .iter()
            .filter_map(|version| version.loaded.bank.stream_settings())
    }
}

impl<F: Float> VoiceSource for SfzSource<F> {
    type Voice = Reading;
    type File = SampleFile<Box<dyn ReadSeek>>;
    type Name = Text;
    type Error = OpenSampleError;

    /// Takes the instruments the node's voices may read, as the replacer has them now: the files
    /// of one a voice states are among them, since an instrument is published before a voice can
    /// read it.
    fn refresh(&mut self) -> bool {
        self.replacer.update_values_in_use(&mut self.instruments)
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
        let Some(region) = loaded.regions.get(voice.region as usize).copied() else {
            return;
        };
        let Some(settings) = loaded.bank.stream_settings() else {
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
        let Some((next, turned)) = loaded
            .sinc
            .upcoming(&loaded.bank, &head, Samples::new(ahead))
        else {
            return;
        };
        spans.extend_from_slice(next.as_slice());
        if let Some(turned) = turned {
            spans.extend_from_slice(turned.as_slice());
        }
    }

    fn paged(&self, sample: SampleId) -> Option<PagedSample<'_>> {
        self.find(sample.instrument)?.bank.paged_sample(sample)
    }

    fn name(&self, sample: SampleId) -> Option<Text> {
        self.find(sample.instrument)?
            .bank
            .sample_path(sample)
            .cloned()
    }

    fn name_to_text(name: &Text) -> Cow<'_, str> {
        name.to_string_lossy()
    }

    fn open(&self, sample: SampleId) -> Result<(Self::File, SampleFormat), OpenSampleError> {
        let loaded = self.find(sample.instrument);
        let file = loaded
            .ok_or(OpenSampleError::NotPaged)?
            .bank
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
