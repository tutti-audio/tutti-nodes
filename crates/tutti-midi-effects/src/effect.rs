//! [`NoteEffect`]: a ledger and the map it moves notes by.

use tutti_ump::Ump;

use crate::ledger::{Counts, NoteLedger, NoteMap};

/// An effect that moves or drops notes: a [`NoteLedger`] and the [`NoteMap`] that is its
/// settings.
///
/// The settings may change at any time. What a change means for a sounding note is the ledger's
/// rule: it keeps what it started with.
#[derive(Debug)]
pub struct NoteEffect<M> {
    ledger: NoteLedger,
    settings: M,
}

impl<M: NoteMap> NoteEffect<M> {
    /// An effect with `settings` that keeps `capacity` notes (see [`NoteLedger`]).
    #[must_use]
    pub fn new(capacity: usize, settings: M) -> Self {
        Self {
            ledger: NoteLedger::new(capacity),
            settings,
        }
    }

    /// The settings of what comes from now on.
    #[must_use]
    pub fn settings(&self) -> &M {
        &self.settings
    }

    /// Sets the settings of what comes from now on.
    pub fn set_settings(&mut self, settings: M) {
        self.settings = settings;
    }

    /// Reads one packet and emits what it becomes. `emit` answers whether it took the packet.
    pub fn receive(&mut self, packet: Ump, emit: impl FnMut(Ump) -> bool) {
        self.ledger.receive(packet, &self.settings, emit);
    }

    /// Sends the Note Offs that were refused ([`NoteLedger::flush`]).
    pub fn flush(&mut self, emit: impl FnMut(Ump) -> bool) {
        self.ledger.flush(emit);
    }

    /// Ends every note it sounds ([`NoteLedger::release_all`]).
    pub fn release_all(&mut self, emit: impl FnMut(Ump) -> bool) {
        self.ledger.release_all(emit);
    }

    /// The Note Offs still to be sent ([`NoteLedger::pending_offs`]).
    #[must_use]
    pub fn pending_offs(&self) -> usize {
        self.ledger.pending_offs()
    }

    /// What was refused, dropped or sent late so far.
    #[must_use]
    pub fn counts(&self) -> Counts {
        self.ledger.counts()
    }
}
