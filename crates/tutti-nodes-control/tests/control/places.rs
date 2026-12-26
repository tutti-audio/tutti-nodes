//! Values replaced under sounding voices, told by how many hold each value.

use core::num::NonZeroUsize;
use std::sync::Arc;

use arc_lend::Collector;
use assert_no_alloc::assert_no_alloc;
use tutti_graph_node::{PrepareContext, RenderConfig};
use tutti_nodes_control::{PlaceReader, PlaceSource, ReaderInUse, Replacer};

/// A source, its replacer and what frees the old tables.
struct Rig {
    source: PlaceSource<u32>,
    replacer: Replacer<u32>,
    collector: Collector,
}

impl Rig {
    fn new(first: &Arc<u32>) -> Self {
        let (source, replacer) = PlaceSource::new(Arc::clone(first));
        Self {
            source,
            replacer,
            collector: Collector::new(),
        }
    }

    fn reader(&mut self, voices: usize) -> Result<PlaceReader<u32>, ReaderInUse> {
        let config = RenderConfig::default();
        let mut cx = PrepareContext::new(&config, &mut self.collector);
        self.source
            .reader(&mut cx, NonZeroUsize::new(voices).unwrap())
    }

    /// Frees the tables no reader reads, and says whether `value` is still kept.
    fn kept(&mut self, value: &Arc<u32>) -> bool {
        self.replacer.collect();
        self.collector.tick();
        Arc::strong_count(value) > 1
    }
}

/// One block: the value new notes sound and its place, with `voices` sounding at their places.
fn block(reader: &mut PlaceReader<u32>, voices: &[usize]) -> (usize, u32) {
    assert_no_alloc(|| {
        let now = reader.read(|table| {
            let place = table.current();
            (place, table.get(place).map_or(0, |value| **value))
        });
        reader.report(voices.iter().copied());
        now
    })
}

#[test]
fn a_value_is_kept_while_a_voice_sounds_it() {
    let [first, second] = [Arc::new(1), Arc::new(2)];
    let mut rig = Rig::new(&first);
    let mut reader = rig.reader(2).unwrap();
    let (old, value) = block(&mut reader, &[]);
    assert_eq!(value, 1);

    rig.replacer.set(Arc::clone(&second));
    let (new, value) = block(&mut reader, &[old]);
    assert_eq!((new != old, value), (true, 2));
    for _ in 0..3 {
        assert!(rig.kept(&first), "a voice sounds it");
        block(&mut reader, &[old]);
    }
    // The voice ends.
    block(&mut reader, &[]);
    rig.replacer.collect();
    block(&mut reader, &[]);
    assert!(!rig.kept(&first));
}

#[test]
fn a_value_set_before_the_node_has_run_waits_and_the_latest_wins() {
    let [first, second, third, fourth] = [1, 2, 3, 4].map(Arc::new);
    let mut rig = Rig::new(&first);
    let mut reader = rig.reader(1).unwrap();
    block(&mut reader, &[]);
    rig.replacer.set(Arc::clone(&second));
    // The table with the second is not taken yet, so the third waits and the fourth takes its
    // place.
    rig.replacer.set(Arc::clone(&third));
    let newest = rig.replacer.set(Arc::clone(&fourth));
    let back = rig.replacer.collect();
    assert!(back.len() == 1 && Arc::ptr_eq(&back[0], &third), "{back:?}");
    assert_eq!(block(&mut reader, &[]).1, 2);
    assert!(!reader.written());
    rig.replacer.collect();
    assert!(reader.written(), "what wakes a sleeping node");
    assert!(!rig.replacer.applied().has_reached(newest));
    assert_eq!(block(&mut reader, &[]).1, 4);
    assert!(rig.replacer.applied().has_reached(newest));
}

#[test]
fn a_value_is_applied_once_a_block_has_read_it() {
    let [first, second, third] = [1, 2, 3].map(Arc::new);
    let mut rig = Rig::new(&first);
    let start = rig.replacer.applied();
    // With no processor a value is in the table at once, and no block has read it.
    let unread = rig.replacer.set(Arc::clone(&second));
    assert!(!start.has_reached(unread));
    assert!(!rig.replacer.applied().has_reached(unread));
    let mut reader = rig.reader(1).unwrap();
    assert!(rig.replacer.applied().has_reached(unread));
    block(&mut reader, &[]);

    let set = rig.replacer.set(Arc::clone(&third));
    assert_eq!(rig.replacer.applied(), unread);
    block(&mut reader, &[]);
    assert_eq!(rig.replacer.applied(), set);
    // Letting the second go is a table of its own, which moves no value.
    rig.replacer.collect();
    assert_eq!(rig.replacer.applied(), set);
    drop(reader);
    let after = rig.replacer.set(Arc::clone(&first));
    assert_eq!(rig.replacer.applied(), set, "no processor took it");
    let _reader = rig.reader(1).unwrap();
    assert_eq!(rig.replacer.applied(), after);
}

#[test]
fn one_reader_at_a_time() {
    let [first, second] = [Arc::new(1), Arc::new(2)];
    let mut rig = Rig::new(&first);
    let reader = rig.reader(1).unwrap();
    assert_eq!(rig.reader(1).err(), Some(ReaderInUse));
    drop(reader);
    // With no reader no note sounds a value.
    rig.replacer.set(Arc::clone(&second));
    let mut reader = rig.reader(1).unwrap();
    assert_eq!(block(&mut reader, &[]).1, 2);
    assert!(!rig.kept(&first));
}

/// A value let go and set again before it was handed back is kept, so it is not said to be let
/// go.
#[test]
fn a_value_set_again_is_not_handed_back() {
    let [first, second, third] = [1, 2, 3].map(Arc::new);
    let mut rig = Rig::new(&first);
    let mut reader = rig.reader(1).unwrap();
    block(&mut reader, &[]);
    rig.replacer.set(Arc::clone(&second));
    block(&mut reader, &[]);
    // This set lets the first go.
    rig.replacer.set(Arc::clone(&third));
    block(&mut reader, &[]);
    rig.replacer.set(Arc::clone(&first));
    let back = rig.replacer.collect();
    assert!(
        !back.iter().any(|value| Arc::ptr_eq(value, &first)),
        "{back:?}"
    );
    block(&mut reader, &[]);
    assert!(rig.kept(&first));
}
