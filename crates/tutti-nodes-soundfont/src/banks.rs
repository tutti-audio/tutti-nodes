//! [`Banks`], the control side of the banks an instrument's notes sound, and the processor's side,
//! [`BankReader`]: [`tutti_nodes_control`]'s places, of banks.

use core::fmt;
use core::num::NonZeroUsize;
use std::sync::Arc;

use tutti_graph_node::{PrepareContext, PrepareError};
use tutti_nodes_control::{PlaceReader, PlaceSource, PlaceTable, Replacer};
use tutti_nodes_instrument::PatchReader;
use tutti_soundfont::Bank;
use tutti_voice_allocation::{Patch, Strike, VoiceSpec};

use crate::patch::voices;
use crate::voice::SoundFontVoice;

/// The banks a block of a SoundFont instrument reads: the one a new note sounds, and those whose
/// notes still do. It is the voices'
/// [`Context`](tutti_voice_allocation::NoteVoice::Context).
pub type BankTable = PlaceTable<Bank>;

/// The [`Patch`] of the bank new notes sound.
struct NewNotes<'a>(&'a BankTable);

impl Patch for NewNotes<'_> {
    fn voices(&self, strike: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
        if let Some(bank) = self.0.get(self.0.current()) {
            voices(bank, strike, spec);
        }
    }
}

/// The patch's end of the banks, and [`Banks`], over `bank`.
#[derive(Clone)]
pub(crate) struct Source(PlaceSource<Bank>);

impl Source {
    pub(crate) fn new(bank: Arc<Bank>) -> (Self, Banks) {
        let (source, places) = PlaceSource::new(bank);
        (Self(source), Banks { places })
    }

    /// The processor's side, for `polyphony` voices.
    pub(crate) fn reader(
        &self,
        cx: &mut PrepareContext<'_>,
        polyphony: NonZeroUsize,
    ) -> Result<BankReader, PrepareError> {
        match self.0.reader(cx, polyphony) {
            Ok(places) => Ok(BankReader { places }),
            Err(_) => Err(PrepareError::Failed(Box::new(BanksInUse))),
        }
    }
}

/// A second processor was asked of a SoundFont patch whose first one lives: [`Banks`] hears one
/// processor. Another instrument, such as that of a bounce, is made with its own.
#[derive(Debug, thiserror::Error)]
#[error("the SoundFont patch's banks are in use by a processor that lives")]
pub struct BanksInUse;

/// Gives a playing SoundFont instrument another bank.
///
/// A published bank is the one new notes sound, from the start of a block; a note that sounds
/// keeps the bank it started with until it ends, and a releasing or pedalled one with it. The
/// channels keep their program, controllers, pedals and tuning. A channel whose program the new
/// bank lacks falls back as [`preset`](crate::preset) says, and is silent where that gives none,
/// with its program number kept for a later bank.
///
/// # Call [`collect`](Self::collect)
///
/// Call [`collect`](Self::collect) regularly, where the app calls `Graph::reclaim`. The node
/// takes one table of banks at a time, so a bank published before the node has run since the
/// last publish **waits**, and only `collect` or another `publish` installs it. **An app that
/// does neither leaves it waiting for good**: the node goes on with the bank before. `collect`
/// is also what lets go of a bank no note sounds any more; without it every such bank stays in
/// memory until the next publish.
///
/// At most polyphony + 2 banks are kept for the node, and one waiting. A bank let go may stay
/// alive until the next `Graph::reclaim`.
///
/// # A node that does not run
///
/// A node in a graph that is not rendering takes nothing, so only the waiting bank changes. A
/// sleeping node is woken by a publish.
#[derive(Debug)]
pub struct Banks {
    places: Replacer<Bank>,
}

impl Banks {
    /// Has the node's new notes sound `bank`, now or, where the node has not taken the last
    /// table, at a later [`collect`](Self::collect). Returns the waiting bank `bank` takes the
    /// place of, which the node never gets. It allocates; call it off the audio thread.
    pub fn publish(&mut self, bank: Arc<Bank>) -> Option<Arc<Bank>> {
        self.places.publish(bank)
    }

    /// Installs the waiting bank, if the node has taken the last table, and lets go of the banks
    /// no note sounds. Hands back each bank let go since the last call
    /// ([`Replacer::collect`]); one may stay alive until the next `Graph::reclaim`. It allocates
    /// and frees; call it off the audio thread.
    pub fn collect(&mut self) -> Vec<Arc<Bank>> {
        self.places.collect()
    }
}

/// The processor's side of a SoundFont instrument's banks: it reads the table in force once a
/// block and reports which of its banks the voices sound.
pub struct BankReader {
    places: PlaceReader<Bank>,
}

impl fmt::Debug for BankReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BankReader").finish_non_exhaustive()
    }
}

impl PatchReader<SoundFontVoice> for BankReader {
    fn read<R>(&mut self, block: impl FnOnce(&dyn Patch, &BankTable) -> R) -> R {
        self.places.read(|table| block(&NewNotes(table), table))
    }

    fn report<'a>(&mut self, voices: impl Iterator<Item = &'a SoundFontVoice>) {
        self.places.report(voices.map(SoundFontVoice::place));
    }

    fn wakes(&mut self) -> bool {
        self.places.written()
    }
}
