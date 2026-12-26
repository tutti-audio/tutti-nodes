//! [`SoundFontHandle`], what the app keeps of an instrument and gives it banks by, and the
//! processor's side of the banks, [`BankReader`]: [`tutti_nodes_control`]'s places, of banks.

use core::fmt;
use core::num::NonZeroUsize;
use std::sync::Arc;

use tutti_graph_node::{PrepareContext, PrepareError};
use tutti_nodes_control::{PlaceReader, PlaceSource, PlaceTable, Replacer};
use tutti_nodes_instrument::{InstrumentControls, InstrumentReadings, PatchReader, VoiceFeed};
use tutti_param::{Controls, Param};
use tutti_rt_seqlock::Generation;
use tutti_soundfont::Bank;
use tutti_units::Amplitude;
use tutti_voice_allocation::{Patch, Strike, VoiceSpec};

use crate::feeder::SoundFontFeeder;
use crate::patch::voices;
use crate::stream::{Feed, HandleStream, NodeStream};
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

/// The patch's end of the banks.
#[derive(Clone)]
pub(crate) struct Source {
    places: PlaceSource<Bank>,
    stream: Arc<NodeStream>,
}

impl Source {
    /// The source and the replacer of a patch whose new notes sound `bank`, and that streams by
    /// `stream`.
    pub(crate) fn new(bank: Arc<Bank>, stream: NodeStream) -> (Self, Replacer<Bank>) {
        let (places, replacer) = PlaceSource::new(bank);
        let stream = Arc::new(stream);
        (Self { places, stream }, replacer)
    }

    /// The processor's side, for `polyphony` voices.
    pub(crate) fn reader(
        &self,
        cx: &mut PrepareContext<'_>,
        polyphony: NonZeroUsize,
    ) -> Result<BankReader, PrepareError> {
        match self.places.reader(cx, polyphony) {
            Ok(places) => Ok(BankReader {
                places,
                feed: self.stream.feed(cx, polyphony)?,
            }),
            Err(_) => Err(PrepareError::Failed(Box::new(BanksInUse))),
        }
    }
}

/// A second processor was asked of a SoundFont patch whose first one lives: [`SoundFontHandle`]
/// hears one processor. Another instrument, such as that of a bounce, is made with its own.
#[derive(Debug, thiserror::Error)]
#[error("the SoundFont patch's banks are in use by a processor that lives")]
pub struct BanksInUse;

/// What the app keeps of a [`SoundFontInstrument`](crate::SoundFontInstrument): its level, its counts,
/// and what gives it another bank while it plays.
///
/// The bank [`set`](Self::set) last is the one new notes sound, from the start of a block; a note
/// that sounds keeps the bank it started with until it ends, and a releasing or pedalled one with
/// it. The channels keep their program, controllers, pedals and tuning. A channel whose program the
/// new bank lacks falls back as [`preset`](crate::preset) says, and is silent where that gives none,
/// with its program number kept for a later bank.
///
/// # Call [`collect`](Self::collect)
///
/// Call [`collect`](Self::collect) regularly, where the app calls `Graph::reclaim`. The node
/// takes one table of banks at a time, so a bank set before the node has run since the last set
/// **waits**, and only `collect` or another `set` installs it. **An app that does neither leaves it
/// waiting for good**: the node goes on with the bank before. `collect` is also what lets go of a
/// bank no note sounds any more; without it every such bank stays in memory.
///
/// At most polyphony + 2 banks are kept for the node, and one waiting. A bank let go may stay
/// alive until the next `Graph::reclaim`.
///
/// # A node that does not run
///
/// A node in a graph that is not rendering takes nothing, so only the waiting bank changes. A set
/// wakes a sleeping node.
#[derive(Debug, Controls)]
pub struct SoundFontHandle {
    /// The gain over the whole output: [`InstrumentControls::level`].
    pub level: Param<Amplitude>,
    /// The counts.
    #[controls(skip)]
    pub readings: InstrumentReadings,
    #[controls(skip)]
    places: Replacer<Bank>,
    #[controls(skip)]
    stream: HandleStream,
}

impl SoundFontHandle {
    pub(crate) fn new(
        controls: InstrumentControls,
        places: Replacer<Bank>,
        stream: HandleStream,
    ) -> Self {
        let InstrumentControls { level, readings } = controls;
        Self {
            level,
            readings,
            places,
            stream,
        }
    }

    /// Has the node's new notes sound `bank`, now or, where the node has not taken the last
    /// table, at a later [`collect`](Self::collect), and answers the generation to compare
    /// [`applied`](Self::applied) with. The newest bank wins: one that waits is let go for it, and
    /// the node never gets it. This allocates; call it off the audio thread.
    pub fn set(&mut self, bank: Arc<Bank>) -> Generation {
        // The feeder has the bank before a voice can read it.
        self.stream.add(&bank);
        self.places.set(bank)
    }

    /// The generation of the last bank the node's new notes sound: a bank is applied once this
    /// [has reached](Generation::has_reached) what its [`set`](Self::set) answered. One that a newer
    /// set replaced counts as applied with the newer one.
    #[must_use]
    pub fn applied(&self) -> Generation {
        self.places.applied()
    }

    /// Installs the waiting bank, if the node has taken the last table, and lets go of the banks
    /// no note sounds. Hands back each bank let go since the last call, those a [`set`](Self::set)
    /// let go among them; one may stay alive until the next `Graph::reclaim`. It allocates
    /// and frees; call it off the audio thread.
    pub fn collect(&mut self) -> Vec<Arc<Bank>> {
        let gone = self.places.collect();
        self.stream.remove(&gone);
        gone
    }

    /// The feeder of the streamed banks the node plays, those loaded with
    /// [`BankLoader::streamed`](tutti_soundfont::BankLoader::streamed): the first call's, and
    /// `None` after. It follows what [`set`](Self::set) sets. With no streamed bank it has
    /// nothing to read.
    ///
    /// An offline render needs none: a node prepared
    /// [`Offline`](tutti_graph_node::RenderMode::Offline) reads for itself as it renders.
    pub fn feeder(&mut self) -> Option<SoundFontFeeder> {
        self.stream.feeder.take()
    }
}

/// The processor's side of a SoundFont instrument's banks: it reads the table in force once a
/// block and reports which of its banks the voices sound.
pub struct BankReader {
    places: PlaceReader<Bank>,
    feed: Feed,
}

impl fmt::Debug for BankReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BankReader").finish_non_exhaustive()
    }
}

impl PatchReader<SoundFontVoice> for BankReader {
    fn read<R>(
        &mut self,
        block: impl FnOnce(&dyn Patch, &BankTable, &mut dyn VoiceFeed<SoundFontVoice>) -> R,
    ) -> R {
        let feed = &mut self.feed;
        self.places
            .read(|table| block(&NewNotes(table), table, feed))
    }

    fn report<'a>(&mut self, voices: impl Iterator<Item = &'a SoundFontVoice>) {
        let feed = &mut self.feed;
        feed.begin();
        self.places.report(voices.map(|voice| {
            feed.sounds(voice);
            voice.place()
        }));
        feed.end();
    }

    fn wakes(&mut self) -> bool {
        self.places.written() || self.feed.has_swaps()
    }
}
