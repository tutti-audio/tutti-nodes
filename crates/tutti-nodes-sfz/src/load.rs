//! [`LoadSfz`], an instrument's text on its way to a [`LoadedSfz`].

use core::fmt;
use core::marker::PhantomData;
use std::sync::Arc;

use tutti_buffers::Float;
use tutti_sfz::{BandLimitError, Bank, BankError, SampleSource, SincTables};
use tutti_sfz_file::Sfz;

use crate::effects::EffectPlan;

/// An instrument's text and where its samples come from, to be made a [`LoadedSfz`] by
/// [`run`](Self::run). Nothing is read until then: the app runs this where it may block and
/// allocate, which is never the audio thread.
///
/// ```
/// use std::borrow::Cow;
/// use tutti_nodes_sfz::{LoadError, LoadSfz};
/// use tutti_sfz::SampleSource;
/// use tutti_sfz_file::{Limits, NoIncludes, Text};
///
/// /// An instrument of generators asks for no file.
/// struct NoFiles;
///
/// impl SampleSource for NoFiles {
///     type Error = std::io::Error;
///
///     fn sample(&mut self, _: &Text) -> Result<Cow<'_, [u8]>, Self::Error> {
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
pub struct LoadSfz<F, S> {
    sfz: Sfz,
    samples: S,
    float: PhantomData<fn() -> F>,
}

impl<F, S> fmt::Debug for LoadSfz<F, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoadSfz").finish_non_exhaustive()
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
        Self {
            sfz,
            samples,
            float: PhantomData,
        }
    }

    /// Decodes every sample the instrument names and makes its tables. The result is shared by
    /// every node that plays it.
    ///
    /// # Errors
    ///
    /// [`LoadError`].
    pub fn run(mut self) -> Result<Arc<LoadedSfz<F>>, LoadError> {
        let bank = Bank::new(&self.sfz, &mut self.samples)?;
        let sinc = SincTables::new(&bank)?;
        let effects = EffectPlan::of(&self.sfz);
        Ok(Arc::new(LoadedSfz {
            bank,
            sinc,
            effects,
        }))
    }
}

/// An instrument ready to play, into a graph of `F`: its [`Bank`] and the tables its voices read
/// by. It does not change once made.
pub struct LoadedSfz<F> {
    pub(crate) bank: Bank,
    pub(crate) sinc: SincTables<F>,
    effects: EffectPlan,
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
