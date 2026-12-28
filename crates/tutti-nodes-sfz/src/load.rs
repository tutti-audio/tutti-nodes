//! [`LoadSfz`], an instrument's text on its way to a [`LoadedSfz`].

use core::fmt;
use core::hash::{Hash, Hasher};
use core::ops::ControlFlow;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use tutti_buffers::Float;
use tutti_sfz::StreamSettings;
use tutti_sfz::io::{Read, Seek};
use tutti_sfz::{
    BandLimitError, Bank, BankError, BankLoader, OpenError, SampleDir, SampleSource, SincTables,
};
use tutti_sfz_file::RegionIndex;
use tutti_sfz_file::{Sfz, SourceNumber};

use crate::effects::EffectPlan;

/// The loading of an SFZ instrument: its parsed text and where its recordings come from.
///
/// [`open`](Self::open) starts one from the path of an `.sfz` file, and [`new`](Self::new) from
/// text you have parsed and a source of your own.
///
/// [`run`](Self::run) does it all at once. [`step`](Self::step) does it a piece at a time, to show
/// progress or give up midway. Nothing is read until then. Run it where it may block and allocate,
/// never on the audio thread.
///
/// # Examples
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
    regions: Box<[RegionIndex]>,
    /// The names the file gives controllers (`label_ccN`).
    labels: BTreeMap<u32, String>,
}

impl<F, S: SampleSource> fmt::Debug for LoadSfz<F, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoadSfz")
            .field("files", &self.files)
            .field("loaded", &self.loaded)
            .finish_non_exhaustive()
    }
}

/// Why an instrument cannot be loaded.
///
/// A recording that cannot be had is no such reason: its region is left out and listed by
/// [`Bank::skipped`].
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum LoadError {
    /// No bank can be made of the instrument.
    #[error("the bank cannot be made: {0}")]
    Bank(#[from] BankError),
    /// The table of an interpolation method a region asks for cannot be made.
    #[error("an interpolation table cannot be made: {0}")]
    Sinc(#[from] BandLimitError),
}

impl<F: Float> LoadSfz<F, SampleDir> {
    /// Reads the `.sfz` file at `path`, and creates a load of it with the recordings of its
    /// directory.
    ///
    /// The text is read now and no recording yet. **An instrument from a stranger can name any file
    /// the program may read**, as [`SampleDir`] says. Turn on the feature of the recordings' format,
    /// such as `decode-wav`.
    ///
    /// # Errors
    ///
    /// Returns an [`OpenError`] if the file cannot be read or its text cannot be parsed.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_nodes_sfz::{LoadSfz, SfzConfig, SfzNode};
    ///
    /// let loaded = LoadSfz::<f32, _>::open("instruments/piano/piano.sfz")?.run()?;
    /// let (node, controls) = SfzNode::new(loaded, SfzConfig::default());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn open(path: impl AsRef<Path>) -> Result<Self, OpenError> {
        Ok(Self::from_loader(BankLoader::open(path)?))
    }
}

impl<F: Float, S: SampleSource> LoadSfz<F, S> {
    /// Creates a load of `sfz`, whose sample files `samples` gives.
    ///
    /// See [`LoadSfz`] for an example.
    pub fn new(sfz: Sfz, samples: S) -> Self {
        Self::from_loader(BankLoader::new(sfz, samples))
    }

    fn from_loader(loader: BankLoader<S>) -> Self {
        Self {
            files: loader.files(),
            loader: Some(loader),
            parsed: None,
            loaded: None,
        }
    }

    /// Returns the load set to keep in memory only the start of each recording, and its loops.
    ///
    /// The node's background work then reads the rest from the files while notes play.
    /// The bank keeps `samples` to open them by. Call it before the first [`step`](Self::step):
    /// what a step has read it has read whole.
    ///
    /// Recordings too short to be worth it, and those that cannot be read in pages, are loaded
    /// whole ([`Bank::whole`]).
    ///
    /// See [Streaming from disk](crate#streaming-from-disk) for an example.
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

    /// Returns how many sample files the instrument names, each counted once.
    #[must_use]
    pub fn files(&self) -> usize {
        self.files
    }

    /// Returns how many of the [`files`](Self::files) have been read.
    ///
    /// One that could not be had or decoded counts too.
    #[must_use]
    pub fn files_read(&self) -> usize {
        self.loader
            .as_ref()
            .map_or(self.files, BankLoader::files_read)
    }

    /// Returns how much of the load is done, from 0 to 1, for a progress bar.
    ///
    /// Each sample file counts the same, whatever its length, and so do finishing the bank and
    /// making the tables. It never goes back, not even at an error, and is 1 once the instrument
    /// is loaded.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_sfz::LoadSfz;
    /// # use tutti_sfz::SampleSource;
    /// # use tutti_sfz_file::{Limits, NoIncludes, Text};
    /// # struct NoFiles;
    /// # impl SampleSource for NoFiles {
    /// #     type Reader<'a> = std::io::Empty;
    /// #     type Error = std::io::Error;
    /// #     fn open(&self, _: &Text) -> Result<Self::Reader<'_>, Self::Error> {
    /// #         Err(std::io::ErrorKind::NotFound.into())
    /// #     }
    /// # }
    ///
    /// let sfz = tutti_sfz_file::parse(b"<region> sample=*sine", &mut NoIncludes, &Limits::default())?;
    /// let mut load = LoadSfz::<f32, _>::new(sfz, NoFiles);
    /// assert_eq!(load.progress(), 0.0);
    /// while load.step()?.is_continue() {}
    /// assert_eq!(load.progress(), 1.0);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn progress(&self) -> f32 {
        if self.loaded.is_some() {
            return 1.0;
        }
        // The bank's own progress has its files and its finishing; the tables are one share more.
        let shares = (self.files + 2) as f64;
        let bank = self
            .loader
            .as_ref()
            .map_or(1.0, |loader| f64::from(loader.progress()));
        (bank * (self.files + 1) as f64 / shares) as f32
    }

    /// Does one bounded step: reads at most one sample file, or makes the tables, which is the
    /// last.
    ///
    /// [`ControlFlow::Break`] says the instrument is loaded, and every later call says the same.
    /// [`run`](Self::run) then returns it at once.
    ///
    /// # Errors
    ///
    /// Returns [`LoadError`]; every later call gives the same.
    ///
    /// # Examples
    ///
    /// A load that can show its progress:
    ///
    /// ```
    /// use tutti_nodes_sfz::LoadSfz;
    /// # use tutti_sfz::SampleSource;
    /// # use tutti_sfz_file::{Limits, NoIncludes, Text};
    /// # /// Where the recordings are: here nowhere, since `*sine` is a tone made by the crate.
    /// # struct NoFiles;
    /// # impl SampleSource for NoFiles {
    /// #     type Reader<'a> = std::io::Empty;
    /// #     type Error = std::io::Error;
    /// #     fn open(&self, _: &Text) -> Result<Self::Reader<'_>, Self::Error> {
    /// #         Err(std::io::ErrorKind::NotFound.into())
    /// #     }
    /// # }
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    ///
    /// let sfz = tutti_sfz_file::parse(b"<region> sample=*sine", &mut NoIncludes, &Limits::default())?;
    /// let mut load = LoadSfz::<f32, _>::new(sfz, NoFiles);
    /// while load.step()?.is_continue() {
    ///     println!("{} of {} files", load.files_read(), load.files());
    /// }
    /// let loaded = load.run()?;
    /// assert_eq!(loaded.bank().len(), 1);
    /// # Ok(())
    /// # }
    /// ```
    pub fn step(&mut self) -> Result<ControlFlow<()>, LoadError> {
        if let Some(loader) = &mut self.loader {
            if loader.step()?.is_break()
                && let Some(loader) = self.loader.take()
            {
                let (bank, sfz, _) = loader.into_parts();
                self.parsed = bank.map(|bank| Parsed {
                    bank,
                    effects: EffectPlan::from_sfz(&sfz),
                    regions: sfz.indexed_regions().map(|(index, _)| index).collect(),
                    labels: (sfz.metadata().controllers.iter())
                        .map(|(&number, label)| (number, label.to_string_lossy().into_owned()))
                        .collect(),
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
                    regions: parsed.regions,
                    labels: parsed.labels,
                })
            });
        }
        Ok(ControlFlow::Break(()))
    }

    /// Does all that is left of the load: decodes every recording the instrument names and makes
    /// its tables.
    ///
    /// The result is shared by every node that plays it. See [`LoadSfz`] for an example.
    ///
    /// # Errors
    ///
    /// Returns [`LoadError`].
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

/// An instrument ready to play, into a graph of `F` (`f32` or `f64` samples).
///
/// It holds the [`Bank`] and the tables its voices read by, and does not change once made. See
/// [`LoadSfz`] for how to make one.
///
/// Two are equal, and hash the same, by the identity of their [`Bank`]: each load makes one equal
/// only to itself, not to another load of the same file.
pub struct LoadedSfz<F> {
    pub(crate) bank: Bank,
    pub(crate) sinc: SincTables<F>,
    effects: EffectPlan,
    /// Each region's number, at its place.
    pub(crate) regions: Box<[RegionIndex]>,
    labels: BTreeMap<u32, String>,
}

impl<F> LoadedSfz<F> {
    /// Returns the bank.
    ///
    /// It lists what was left out of the file ([`Bank::skipped`] and its siblings) and how many
    /// outputs it uses ([`Bank::outputs`]).
    pub fn bank(&self) -> &Bank {
        &self.bank
    }

    /// The name the file gives the controller `number` (`label_ccN`), if it gives one.
    pub(crate) fn label(&self, number: SourceNumber) -> Option<&str> {
        self.labels
            .get(&u32::from(number.get()))
            .map(String::as_str)
    }

    /// Returns the effects the file asks for after the node, and their routing.
    pub fn effects(&self) -> &EffectPlan {
        &self.effects
    }
}

impl<F> PartialEq for LoadedSfz<F> {
    fn eq(&self, other: &Self) -> bool {
        self.bank == other.bank
    }
}

impl<F> Eq for LoadedSfz<F> {}

impl<F> Hash for LoadedSfz<F> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.bank.hash(state);
    }
}

impl<F> fmt::Debug for LoadedSfz<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoadedSfz")
            .field("regions", &self.bank.len())
            .finish_non_exhaustive()
    }
}
