//! What [`Replacer::collect`] hands back, with a processor's side driven by hand.

use core::num::NonZeroUsize;
use std::sync::Arc;

use arc_lend::Collector;
use tutti_graph_node::{PrepareContext, RenderConfig};

use super::{PlaceReader, PlaceSource, Replacer};

fn played() -> (Arc<u8>, Replacer<u8>, PlaceReader<u8>) {
    let first = Arc::new(1);
    let (source, replacer) = PlaceSource::new(Arc::clone(&first));
    let (config, mut collector) = (RenderConfig::default(), Collector::new());
    let mut cx = PrepareContext::new(&config, &mut collector);
    let voices = NonZeroUsize::new(2).expect("two");
    let reader = source.reader(&mut cx, voices).expect("the only reader");
    (first, replacer, reader)
}

/// A block whose voices sound the values at `places`, `None` for the new note's.
fn block(reader: &mut PlaceReader<u8>, places: &[Option<usize>]) -> usize {
    let current = reader.read(|table| table.current());
    reader.report(places.iter().map(|place| place.unwrap_or(current)));
    current
}

#[test]
fn a_value_comes_back_once_its_last_voice_has_ended() {
    let (first, mut replacer, mut reader) = played();
    let at_first = block(&mut reader, &[None]);
    let _ = replacer.publish(Arc::new(2));
    assert_eq!(replacer.collect(), [], "the node has not taken the table");
    block(&mut reader, &[Some(at_first)]);
    assert_eq!(replacer.collect(), [], "a voice sounds it");
    block(&mut reader, &[None]);
    let back = replacer.collect();
    assert!(back.len() == 1 && Arc::ptr_eq(&back[0], &first), "{back:?}");
    block(&mut reader, &[None]);
    assert_eq!(replacer.collect(), [], "once");
}

/// What a publish lets go of on its way is handed back by the next collect.
#[test]
fn a_value_a_publish_lets_go_of_comes_back() {
    let (first, mut replacer, mut reader) = played();
    block(&mut reader, &[]);
    let _ = replacer.publish(Arc::new(2));
    block(&mut reader, &[]);
    let _ = replacer.publish(Arc::new(3));
    assert_eq!(replacer.collect(), [first]);
}

/// A value published again is kept while one place has it.
#[test]
fn a_value_still_kept_does_not_come_back() {
    let (first, mut replacer, mut reader) = played();
    block(&mut reader, &[]);
    let _ = replacer.publish(Arc::new(2));
    block(&mut reader, &[]);
    let _ = replacer.publish(Arc::clone(&first));
    block(&mut reader, &[]);
    assert_eq!(replacer.collect(), [Arc::new(2)]);
}

#[test]
fn with_no_processor_every_value_but_the_new_notes_comes_back() {
    let (first, mut replacer, mut reader) = played();
    block(&mut reader, &[]);
    drop(reader);
    let _ = replacer.publish(Arc::new(2));
    assert_eq!(replacer.collect(), [first]);
}
