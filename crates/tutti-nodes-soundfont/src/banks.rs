//! [`Banks`], the control side of the banks an instrument's notes sound, and the processor's side,
//! [`BankReader`].
//!
//! # The handshake
//!
//! The control side publishes a [`BankTable`]: places for banks, one of them the place a new note
//! sounds, under a number. A voice keeps its bank's place, never the bank. At the end of each
//! block the processor writes how many voices sound at each place, and then the number of the
//! table the block read.
//!
//! The control side publishes only once it reads back the number it published last, so no table
//! is passed over while the processor may be starting notes by it. It then lets a bank go from a
//! place that is not the new note's and that no voice sounds: no later block starts a note
//! there, so a count of zero stays zero. It reads the number before the counts: a note on such a
//! place was started by a block that read an earlier table, so by one before the block that wrote
//! the number, and what that block counted is seen once the number is.

use core::fmt;
use core::num::NonZeroUsize;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use arc_lend::Publisher;
use tutti_graph_node::{PrepareContext, PrepareError};
use tutti_nodes_control::Published;
use tutti_nodes_instrument::PatchReader;
use tutti_rt_metrics::{Gauge, GaugeWriter, gauge};
use tutti_rt_seqlock::Generation;
use tutti_soundfont::Bank;
use tutti_voice_allocation::{Patch, Strike, VoiceSpec};

use crate::patch::voices;
use crate::voice::SoundFontVoice;

/// The banks a block of a SoundFont instrument reads: the one a new note sounds, and those whose
/// notes still do. It is the voices'
/// [`Context`](tutti_voice_allocation::NoteVoice::Context), and the [`Patch`] of the bank new
/// notes sound.
pub struct BankTable {
    number: Generation,
    current: usize,
    places: Box<[Option<Arc<Bank>>]>,
}

impl BankTable {
    /// A table of `places` places with `bank` in the first, where new notes sound it.
    fn of(number: Generation, bank: Arc<Bank>, places: usize) -> Self {
        let mut table: Box<[Option<Arc<Bank>>]> = vec![None; places].into();
        table[0] = Some(bank);
        Self {
            number,
            current: 0,
            places: table,
        }
    }

    /// The place of the bank a new note sounds.
    pub(crate) fn current(&self) -> usize {
        self.current
    }

    /// The bank at `place`.
    pub(crate) fn bank(&self, place: usize) -> Option<&Arc<Bank>> {
        self.places.get(place)?.as_ref()
    }
}

impl fmt::Debug for BankTable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BankTable")
            .field("number", &self.number)
            .field("current", &self.current)
            .finish_non_exhaustive()
    }
}

impl Patch for BankTable {
    fn voices(&self, strike: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
        if let Some(bank) = self.bank(self.current) {
            voices(bank, strike, spec);
        }
    }
}

/// What [`Banks`] and the patch share. No audio thread takes the lock.
struct Shared {
    tables: Publisher<BankTable>,
    state: Mutex<State>,
}

struct State {
    /// The number of the last table that had a new one.
    issued: Generation,
    /// What the processor writes, once one has been made.
    processor: Option<Reports>,
}

/// The control side's ends of what a processor writes.
struct Reports {
    /// Upgrades while the processor lives.
    alive: Weak<()>,
    taken: Gauge<Generation>,
    sounding: Box<[Gauge<u32>]>,
}

impl State {
    fn live(&self) -> Option<&Reports> {
        self.processor
            .as_ref()
            .filter(|reports| reports.alive.strong_count() > 0)
    }

    fn next(&mut self) -> Generation {
        self.issued = Generation::new(self.issued.get().wrapping_add(1));
        self.issued
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        // Every field is whole between two statements, so a panic left nothing half done.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The patch's end of the banks, and [`Banks`], over `bank`.
pub(crate) struct Source(Arc<Shared>);

impl Clone for Source {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl Source {
    pub(crate) fn new(bank: Arc<Bank>) -> (Self, Banks) {
        let number = Generation::new(0);
        let shared = Arc::new(Shared {
            tables: Publisher::new(BankTable::of(number, bank, 1)),
            state: Mutex::new(State {
                issued: number,
                processor: None,
            }),
        });
        let banks = Banks {
            shared: Arc::clone(&shared),
            waiting: None,
        };
        (Self(shared), banks)
    }

    /// The processor's side, for `polyphony` voices.
    pub(crate) fn reader(
        &self,
        cx: &mut PrepareContext<'_>,
        polyphony: NonZeroUsize,
    ) -> Result<BankReader, PrepareError> {
        let shared = &self.0;
        let mut state = shared.state();
        if state.live().is_some() {
            return Err(PrepareError::Failed(Box::new(BanksInUse)));
        }
        // A place for the bank of each voice, one for the bank new notes sound, which may have
        // none, and one for the bank that comes next.
        let places = polyphony.get() + 2;
        let published = shared.tables.current();
        let bank = published
            .bank(published.current)
            .expect("a table has a bank where new notes sound");
        shared
            .tables
            .publish(BankTable::of(state.issued, Arc::clone(bank), places));
        let tables = Published::new(&shared.tables, cx);
        let (writers, sounding): (Vec<_>, Vec<_>) = (0..places).map(|_| gauge(0_u32)).unzip();
        let (taken_writer, taken) = gauge(state.issued);
        let alive = Arc::new(());
        state.processor = Some(Reports {
            alive: Arc::downgrade(&alive),
            taken,
            sounding: sounding.into(),
        });
        Ok(BankReader {
            tables,
            read: state.issued,
            counts: vec![0; places].into(),
            sounding: writers.into(),
            taken: taken_writer,
            _alive: alive,
        })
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
pub struct Banks {
    shared: Arc<Shared>,
    /// The bank published that the node cannot yet be given.
    waiting: Option<Arc<Bank>>,
}

impl fmt::Debug for Banks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Banks")
            .field("waiting", &self.waiting.is_some())
            .finish_non_exhaustive()
    }
}

impl Banks {
    /// Has the node's new notes sound `bank`, now or, where the node has not taken the last
    /// table, at a later [`collect`](Self::collect). Returns the waiting bank `bank` takes the
    /// place of, which the node never gets. It allocates; call it off the audio thread.
    pub fn publish(&mut self, bank: Arc<Bank>) -> Option<Arc<Bank>> {
        let replaced = self.waiting.replace(bank);
        self.collect();
        replaced
    }

    /// Installs the waiting bank, if the node has taken the last table, and lets go of the banks
    /// no note sounds. It allocates and frees; call it off the audio thread.
    pub fn collect(&mut self) {
        let mut state = self.shared.state();
        let tables = &self.shared.tables;
        let Some(reports) = state.live() else {
            // No processor reads a table, so no note sounds any bank.
            let published = tables.current();
            let stale = published.places.len() > 1;
            let waiting = self.waiting.take();
            if waiting.is_none() && !stale {
                return;
            }
            if let Some(bank) = waiting.or_else(|| published.bank(published.current).cloned()) {
                let number = state.next();
                tables.publish(BankTable::of(number, bank, 1));
            }
            return;
        };
        // The number first, then the counts: see the module's handshake.
        if reports.taken.get() != state.issued {
            return;
        }
        let published = tables.current();
        let mut places: Box<[Option<Arc<Bank>>]> = published
            .places
            .iter()
            .zip(&reports.sounding)
            .enumerate()
            .map(|(place, (bank, sounding))| {
                let kept = place == published.current || sounding.get() > 0;
                bank.clone().filter(|_| kept)
            })
            .collect();
        let kept = |places: &[Option<Arc<Bank>>]| places.iter().flatten().count();
        if self.waiting.is_none() && kept(&places) == kept(&published.places) {
            return;
        }
        let mut current = published.current;
        // The voices sound at most as many places as there are voices and the current one is one
        // more, so a place is free.
        let free = places
            .iter_mut()
            .enumerate()
            .find(|(_, bank)| bank.is_none());
        if let Some((place, free)) = free
            && let Some(bank) = self.waiting.take()
        {
            *free = Some(bank);
            current = place;
        }
        let number = state.next();
        tables.publish(BankTable {
            number,
            current,
            places,
        });
    }
}

/// The processor's side of a SoundFont instrument's banks: it reads the table in force once a
/// block and reports which of its banks the voices sound.
pub struct BankReader {
    tables: Published<BankTable>,
    /// The number of the table the block read.
    read: Generation,
    /// The voices at each place, kept while they are counted.
    counts: Box<[u32]>,
    sounding: Box<[GaugeWriter<u32>]>,
    taken: GaugeWriter<Generation>,
    /// What [`Banks`] tells a living processor by.
    _alive: Arc<()>,
}

impl fmt::Debug for BankReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BankReader")
            .field("read", &self.read)
            .finish_non_exhaustive()
    }
}

impl BankReader {
    fn lend<R>(&mut self, block: impl FnOnce(&BankTable) -> R) -> R {
        let read = &mut self.read;
        self.tables.read(|table| {
            *read = table.number;
            block(table)
        })
    }

    /// Writes how many voices sound at each place, `voices` being the place of each, and then the
    /// number of the table read.
    fn count(&mut self, voices: impl Iterator<Item = usize>) {
        self.counts.fill(0);
        for place in voices {
            if let Some(count) = self.counts.get_mut(place) {
                *count += 1;
            }
        }
        for (gauge, &count) in self.sounding.iter_mut().zip(&self.counts) {
            gauge.set(count);
        }
        self.taken.set(self.read);
    }
}

impl PatchReader<SoundFontVoice> for BankReader {
    fn read<R>(&mut self, block: impl FnOnce(&dyn Patch, &BankTable) -> R) -> R {
        self.lend(|table| block(table, table))
    }

    fn report<'a>(&mut self, voices: impl Iterator<Item = &'a SoundFontVoice>) {
        self.count(voices.map(SoundFontVoice::place));
    }

    fn wakes(&mut self) -> bool {
        self.tables.written()
    }
}

#[cfg(all(test, loom))]
mod model;
