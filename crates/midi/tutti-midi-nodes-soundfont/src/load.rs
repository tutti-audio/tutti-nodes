//! [`LoadBank`], the bytes of a file on their way to a bank.

use std::sync::Arc;

use tutti_soundfont::{Bank, BankError};
use tutti_soundfont_file::ParseError;

/// The bytes of a SoundFont 2 file, to be made a [`Bank`] by [`run`](Self::run). Nothing is
/// read until then: the app reads the file, and runs this where it may block and allocate,
/// which is never the audio thread.
///
/// ```
/// use tutti_midi_nodes_soundfont::{LoadBank, LoadError};
///
/// let load = LoadBank::new(b"not a SoundFont".to_vec());
/// assert!(matches!(load.run(), Err(LoadError::File(_))));
/// ```
#[derive(Clone, Debug)]
#[must_use = "a load does nothing until it is run"]
pub struct LoadBank {
    bytes: Vec<u8>,
}

/// Why a file is no bank.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum LoadError {
    /// The bytes are no SoundFont file.
    #[error("the file is no SoundFont bank: {0}")]
    File(#[from] ParseError),
    /// The file is one a bank cannot be made of, such as one with a compressed sample without
    /// the `sf3` feature ([`BankError::CompressedSample`]).
    #[error("the bank cannot be made: {0}")]
    Bank(#[from] BankError),
}

impl LoadBank {
    /// A load of the file whose bytes these are.
    pub fn new(bytes: Vec<u8>) -> Self {
        Self { bytes }
    }

    /// Parses the file and makes its bank, which is shared by every instrument that plays it.
    /// The bytes are dropped: the bank owns its sample data.
    ///
    /// # Errors
    ///
    /// [`LoadError::File`] for bytes that are no SoundFont file, and [`LoadError::Bank`] for one
    /// that no bank can be made of.
    pub fn run(self) -> Result<Arc<Bank>, LoadError> {
        let file = tutti_soundfont_file::parse(&self.bytes)?;
        Ok(Arc::new(Bank::new(&file)?))
    }
}
