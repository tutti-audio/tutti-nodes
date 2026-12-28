//! A `loom` model of the replacement of a value: the shipped [`Replacer`](super::Replacer) and
//! [`PlaceReader`], whose atomics are loom's under the flag (those of `arc-lend` and of the
//! gauges).
//!
//! ```text
//! LOOM_MAX_PREEMPTIONS=3 cargo --config 'build.rustflags=["--cfg=loom"]' \
//!     test -p tutti-nodes-control --release --lib
//! ```
//!
//! The control thread sets two values while the audio thread renders two blocks, the first
//! starting a note. No block finds the note's place empty, or with another value: the model fails
//! when a count is read before the number of the table taken, and when a table is published
//! before the last one is taken.

use core::num::NonZeroUsize;
use std::sync::Arc;

use arc_lend::Collector;
use loom::thread;
use tutti_graph_node::tutti_rt_notify::Notifiers;
use tutti_graph_node::{BackgroundWork, PrepareContext, RenderConfig, WorkContext};
use tutti_units::Frame;

use super::{PlaceReader, PlaceSource};

/// The place a note started at, and the value it found there.
type Note = (usize, Arc<u32>);

/// One block: a note starts if none has, and the table holds every note's value.
fn block(reader: &mut PlaceReader<u32>, note: &mut Option<Note>) {
    reader.read(Frame::ZERO, |table| {
        let (place, value) = note.get_or_insert_with(|| {
            let place = table.current();
            let value = table.get(place).expect("a value new notes sound");
            (place, Arc::clone(value))
        });
        let found = table.get(*place);
        assert!(
            found.is_some_and(|found| Arc::ptr_eq(found, value)),
            "the note's value has left its place"
        );
    });
    reader.report_sounding_places(note.iter().map(|&(place, _)| place));
}

#[test]
fn no_voice_finds_its_value_gone_or_replaced() {
    let [first, second, third] = [Arc::new(1_u32), Arc::new(2), Arc::new(3)];
    loom::model(move || {
        let (source, replacer) = PlaceSource::new(Arc::clone(&first));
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
        replacer.set(Arc::clone(&second));
        let newest = replacer.set(Arc::clone(&third));
        let (mut reader, mut note) = audio.join().expect("the audio thread");
        // The table in force once both have finished.
        block(&mut reader, &mut note);
        // The newest value is taken once the work has passed it on.
        let (notifiers, _tick) = Notifiers::stepped();
        let (notifier, _listener) = notifiers.notifier();
        let mut work = source.work();
        work.step(&mut WorkContext::new(Frame::ZERO, &notifier))
            .expect("it cannot fail");
        reader.read(Frame::ZERO, |table| {
            let sounds = table.get(table.current());
            assert!(sounds.is_some_and(|value| Arc::ptr_eq(value, &third)));
        });
        reader.report_sounding_places(note.iter().map(|&(place, _)| place));
        assert!(replacer.running().generation.has_reached(newest));
    });
}
