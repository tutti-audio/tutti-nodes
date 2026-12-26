//! [`LoadSfz`], an instrument's text on its way to a [`LoadedSfz`].

use core::fmt;
use core::ops::ControlFlow;
use std::sync::Arc;

use tutti_buffers::Float;
#[cfg(streams)]
use tutti_sfz::StreamSettings;
#[cfg(streams)]
use tutti_sfz::io::{Read, Seek};
use tutti_sfz::{BandLimitError, Bank, BankError, BankLoader, SampleSource, SincTables};
#[cfg(streams)]
use tutti_sfz_file::RegionIndex;
use tutti_sfz_file::Sfz;

use crate::effects::EffectPlan;

/// An instrument's text and where its samples come from, to be made a [`LoadedSfz`] by
/// [`run`](Self::run), or by [`step`](Self::step) for an app that shows progress or can give up
/// midway. Nothing is read until then: the app runs this where it may block and allocate, which
/// is never the audio thread.
///
/// ```
/// use tutti_nodes_sfz::{LoadError, LoadSfz};
/// use tutti_sfz::SampleSource;
/// use tutti_sfz_file::{Limits, NoIncludes, Text};
///
/// /// An instrument of generators asks for no file.
/// struct NoFiles;
///
/// impl SampleSource for NoFiles {
///     type Reader<'a> = std::io::Empty;
///     type Error = std::io::Error;
///
///     fn open(&self, _: &Text) -> Result<Self::Reader<'_>, Self::Error> {
///         Err(std::io::ErrorKind::NotFound.into())
///     }
/// }
///
/// let text = b"<region> sample=*sine";
/// let sfz = tutti_sfz_file::parse(text, &mut NoIncludes, &Limits::default())?;
/// let loaded = LoadSfz::<f32, _>::new(sfz, NoFiles).run()?;
/// assert_eq!(loaded.bank().len(), 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[must_use = "a load does nothing until it is run"]
pub struct LoadSfz<F, S: SampleSource> {
    /// Until the bank is made.
    loader: Option<BankLoader<S>>,
    files: usize,
    /// From then until the tables are.
    parsed: Option<Parsed>,
    loaded: Option<Arc<LoadedSfz<F>>>,
}

/// What a finished read of the files leaves for the tables.
struct Parsed {
    bank: Bank,
    effects: EffectPlan,
    /// Each region's number, at its place.
    #[cfg(streams)]
    regions: Box<[RegionIndex]>,
}

impl<F, S: SampleSource> fmt::Debug for LoadSfz<F, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoadSfz")
            .field("files", &self.files)
            .field("loaded", &self.loaded)
            .finish_non_exhaustive()
    }
}

/// Why an instrument cannot be loaded. A sample that cannot be had is no such reason: its region
/// is left out and listed by [`Bank::skipped`].
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum LoadError {
    /// No bank can be made of the instrument.
    #[error("the bank cannot be made: {0}")]
    Bank(#[from] BankError),
    /// The table of an interpolation kernel a region asks for cannot be made.
    #[error("an interpolation table cannot be made: {0}")]
    Sinc(#[from] BandLimitError),
}

impl<F: Float, S: SampleSource> LoadSfz<F, S> {
    /// A load of `sfz`, whose sample files `samples` gives.
    pub fn new(sfz: Sfz, samples: S) -> Self {
        let loader = BankLoader::new(sfz, samples);
        Self {
            files: loader.files(),
            loader: Some(loader),
            parsed: None,
            loaded: None,
        }
    }

    /// Has the load keep in memory only the start of each sample, and its loops, and a
    /// [feeder](crate::SfzHandle::feeder) read the rest from the files while notes play. The
    /// bank keeps `samples` to open them by. Say so before the first [`step`](Self::step): what
    /// a step has read it has read whole.
    ///
    /// Samples too short to be worth it, and those that cannot be read in pages, are loaded
    /// whole ([`Bank::whole`]).
    #[cfg(streams)]
    pub fn streamed<R>(mut self, settings: StreamSettings) -> Self
    where
        S: Clone + Send + Sync + 'static,
        S: for<'a> SampleSource<Reader<'a> = R>,
        S::Error: Send + Sync + 'static,
        R: Read + Seek + Send + 'static,
    {
        self.loader = self.loader.map(|loader| loader.streamed(settings));
        self
    }

    /// The sample files the instrument names, each counted once.
    #[must_use]
    pub fn files(&self) -> usize {
        self.files
    }

    /// How many of the [`files`](Self::files) have been read. One that could not be had or
    /// decoded counts too.
    #[must_use]
    pub fn files_read(&self) -> usize {
        self.loader
            .as_ref()
            .map_or(self.files, BankLoader::files_read)
    }

    /// One bounded step: reads at most one sample file, or makes the tables, which is the last.
    /// [`ControlFlow::Break`] says the instrument is loaded, and every later call says the same;
    /// [`run`](Self::run) then returns it at once.
    ///
    /// # Errors
    ///
    /// [`LoadError`]; every later call gives the same.
    pub fn step(&mut self) -> Result<ControlFlow<()>, LoadError> {
        if let Some(loader) = &mut self.loader {
            if loader.step()?.is_break()
                && let Some(loader) = self.loader.take()
            {
                let (bank, sfz, _) = loader.into_parts();
                self.parsed = bank.map(|bank| Parsed {
                    bank,
                    effects: EffectPlan::of(&sfz),
                    #[cfg(streams)]
                    regions: sfz.indexed_regions().map(|(index, _)| index).collect(),
                });
            }
            return Ok(ControlFlow::Continue(()));
        }
        if let Some(parsed) = &self.parsed {
            let sinc = SincTables::new(&parsed.bank)?;
            self.loaded = self.parsed.take().map(|parsed| {
                Arc::new(LoadedSfz {
                    bank: parsed.bank,
                    sinc,
                    effects: parsed.effects,
                    #[cfg(streams)]
                    regions: parsed.regions,
                })
            });
        }
        Ok(ControlFlow::Break(()))
    }

    /// Does all that is left of the load: decodes every sample the instrument names and makes its
    /// tables. The result is shared by every node that plays it.
    ///
    /// # Errors
    ///
    /// [`LoadError`].
    pub fn run(mut self) -> Result<Arc<LoadedSfz<F>>, LoadError> {
        loop {
            if self.step()?.is_break()
                && let Some(loaded) = self.loaded.take()
            {
                return Ok(loaded);
            }
        }
    }
}

/// An instrument ready to play, into a graph of `F`: its [`Bank`] and the tables its voices read
/// by. It does not change once made.
pub struct LoadedSfz<F> {
    pub(crate) bank: Bank,
    pub(crate) sinc: SincTables<F>,
    effects: EffectPlan,
    /// Each region's number, at its place.
    #[cfg(streams)]
    pub(crate) regions: Box<[RegionIndex]>,
}

impl<F> LoadedSfz<F> {
    /// The bank: what was left out of the file ([`Bank::skipped`] and its siblings) and how many
    /// outputs it uses ([`Bank::outputs`]).
    pub fn bank(&self) -> &Bank {
        &self.bank
    }

    /// The effects the file asks for after the node, and their routing.
    pub fn effects(&self) -> &EffectPlan {
        &self.effects
    }
}

impl<F> fmt::Debug for LoadedSfz<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoadedSfz")
            .field("regions", &self.bank.len())
            .finish_non_exhaustive()
    }
}
