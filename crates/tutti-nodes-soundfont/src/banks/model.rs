//! A `loom` model of the change of a bank: the shipped [`Banks`] and [`BankReader`], whose atomics
//! are loom's under the flag (those of `arc-lend` and of the gauges).
//!
//! ```text
//! LOOM_MAX_PREEMPTIONS=3 cargo --config 'build.rustflags=["--cfg=loom"]' \
//!     test -p tutti-nodes-soundfont --release --lib
//! ```
//!
//! The control thread publishes two banks while the audio thread renders two blocks, the first
//! starting a note. No block finds the note's place empty, or with another bank: the model fails
//! when a count is read before the number of the table taken, and when a table is published
//! before the last one is taken.

use core::num::NonZeroUsize;
use std::sync::Arc;

use arc_lend::Collector;
use loom::thread;
use tutti_graph_node::{PrepareContext, RenderConfig};
use tutti_soundfont::Bank;

use super::{BankReader, BankTable, Source};
use crate::load::LoadBank;

fn bank() -> Arc<Bank> {
    LoadBank::new(tutti_soundfont_file_testing::Bank::default().bytes())
        .run()
        .expect("a bank of nothing")
}

/// The place a note started at, and the bank it found there.
type Note = (usize, Arc<Bank>);

/// One block: a note starts if none has, and the table holds every note's bank.
fn block(reader: &mut BankReader, note: &mut Option<Note>) {
    reader.lend(|table: &BankTable| {
        let (place, bank) = note.get_or_insert_with(|| {
            let place = table.current();
            let bank = table.bank(place).expect("a bank new notes sound");
            (place, Arc::clone(bank))
        });
        let found = table.bank(*place);
        assert!(
            found.is_some_and(|found| Arc::ptr_eq(found, bank)),
            "the note's bank has left its place"
        );
    });
    reader.count(note.iter().map(|&(place, _)| place));
}

#[test]
fn no_voice_finds_its_bank_gone_or_replaced() {
    let [first, second, third] = [bank(), bank(), bank()];
    loom::model(move || {
        let (source, mut banks) = Source::new(Arc::clone(&first));
        let config = RenderConfig::default();
        let mut collector = Collector::new();
        let mut cx = PrepareContext::new(&config, &mut collector);
        let mut reader = source
            .reader(&mut cx, NonZeroUsize::MIN)
            .expect("the first processor");

        let audio = thread::spawn(move || {
            let mut note = None;
            block(&mut reader, &mut note);
            block(&mut reader, &mut note);
            (reader, note)
        });
        drop(banks.publish(Arc::clone(&second)));
        drop(banks.publish(Arc::clone(&third)));
        let (mut reader, mut note) = audio.join().expect("the audio thread");
        // The table in force once both have finished.
        block(&mut reader, &mut note);
    });
}
