//! Values replaced under sounding voices, told by how many hold each value.

use core::num::NonZeroUsize;
use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Waker};

use arc_lend::Collector;
use assert_no_alloc::assert_no_alloc;
use tutti_graph_node::tutti_rt_notify::Notifiers;
use tutti_graph_node::{
    BackgroundWork, Due, PrepareContext, RenderConfig, RenderMode, WorkContext,
};
use tutti_nodes_control::{PlaceReader, PlaceSource, ReaderInUse, Replacer, ReplacerWork};
use tutti_units::Frame;

/// Asks `work` how urgent it is, as a queue does, and takes a step if it says at once.
fn serve(work: &mut ReplacerWork<u32>) {
    let (notifiers, _tick) = Notifiers::new();
    let (notifier, _listener) = notifiers.notifier();
    let mut cx = WorkContext::new(Frame::ZERO, &notifier);
    // A step may leave more to do, such as a value let go by the value it let in.
    for _ in 0..3 {
        if !matches!(work.due(&mut cx), Due::Now { .. }) {
            return;
        }
        work.step(&mut cx).expect("it cannot fail");
    }
    panic!("there is work after three steps");
}

/// A source, its replacer and work, and what frees the old tables.
struct Rig {
    source: PlaceSource<u32>,
    replacer: Replacer<u32>,
    work: ReplacerWork<u32>,
    collector: Collector,
}

impl Rig {
    fn new(first: &Arc<u32>) -> Self {
        let (source, replacer) = PlaceSource::new(Arc::clone(first));
        let work = source.work();
        Self {
            source,
            replacer,
            work,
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
        serve(&mut self.work);
        self.collector.tick();
        Arc::strong_count(value) > 1
    }
}

/// One block: the value new notes sound and its place, with `voices` sounding at their places.
fn block(reader: &mut PlaceReader<u32>, voices: &[usize]) -> (usize, u32) {
    assert_no_alloc(|| {
        let now = reader.read(Frame::ZERO, |table| {
            let place = table.current();
            (place, table.get(place).map_or(0, |value| **value))
        });
        reader.report_sounding_places(voices.iter().copied());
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
    serve(&mut rig.work);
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
    assert_eq!(Arc::strong_count(&third), 1, "never to be let in");
    assert_eq!(block(&mut reader, &[]).1, 2);
    assert!(!reader.has_new_value());
    serve(&mut rig.work);
    assert!(reader.has_new_value(), "what wakes a sleeping node");
    assert!(!rig.replacer.running().generation.has_reached(newest));
    assert_eq!(block(&mut reader, &[]).1, 4);
    assert!(rig.replacer.running().generation.has_reached(newest));
}

#[test]
fn a_value_runs_from_the_first_frame_of_the_first_block_that_reads_it() {
    let [first, second, third] = [1, 2, 3].map(Arc::new);
    let mut rig = Rig::new(&first);
    let start = rig.replacer.running().generation;
    // With no processor a value is in the table at once, and no block has read it.
    let unread = rig.replacer.set(Arc::clone(&second));
    assert!(!start.has_reached(unread));
    assert!(!rig.replacer.running().generation.has_reached(unread));
    let mut reader = rig.reader(1).unwrap();
    assert!(!rig.replacer.running().generation.has_reached(unread));
    let at = |reader: &mut PlaceReader<u32>, frame: u64| {
        reader.read(Frame::new(frame), |_| {});
        reader.report_sounding_places([].into_iter());
    };
    at(&mut reader, 100);
    let running = rig.replacer.running();
    assert_eq!(
        (running.generation, running.since),
        (unread, Frame::new(100))
    );

    let set = rig.replacer.set(Arc::clone(&third));
    assert_eq!(rig.replacer.running().generation, unread);
    at(&mut reader, 200);
    at(&mut reader, 300);
    // Letting the second go is a table of its own, which moves no value and no frame.
    serve(&mut rig.work);
    at(&mut reader, 400);
    let running = rig.replacer.running();
    assert_eq!((running.generation, running.since), (set, Frame::new(200)));

    drop(reader);
    let after = rig.replacer.set(Arc::clone(&first));
    assert_eq!(
        rig.replacer.running().generation,
        set,
        "no processor took it"
    );
    let mut reader = rig.reader(1).unwrap();
    reader.read(Frame::new(500), |_| {});
    let running = rig.replacer.running();
    assert_eq!(
        (running.generation, running.since),
        (after, Frame::new(500))
    );
}

/// What a set lets go of on its way, and what waits to be replaced, is dropped.
#[test]
fn a_value_that_no_voice_sounds_is_dropped() {
    let [first, second, third] = [1, 2, 3].map(Arc::new);
    let mut rig = Rig::new(&first);
    let mut reader = rig.reader(1).unwrap();
    block(&mut reader, &[]);
    rig.replacer.set(Arc::clone(&second));
    block(&mut reader, &[]);
    rig.replacer.set(Arc::clone(&third));
    block(&mut reader, &[]);
    assert!(!rig.kept(&first));
    block(&mut reader, &[]);
    assert!(!rig.kept(&second));
}

/// The processor tells the work when a value can go: nothing else has to ask it.
#[test]
fn the_work_is_notified_when_a_value_can_be_let_in_or_dropped() {
    let [first, second, third] = [1, 2, 3].map(Arc::new);
    let (source, replacer) = PlaceSource::new(Arc::clone(&first));
    let (notifiers, tick) = Notifiers::new();
    let mut tick = tick.expect("a thread can wait here");
    let handle = notifiers.handle();
    let (config, mut collector) = (RenderConfig::default(), Collector::new());
    let mut cx = PrepareContext::new(&config, &mut collector).with_notifiers(&handle);
    let mut reader = source.reader(&mut cx, NonZeroUsize::MIN).unwrap();
    let (_, mut listener) = cx.into_notifier().expect("the reader asked for it");
    let mut notified = move || {
        tick.run_once(std::time::Duration::ZERO);
        let mut cx = Context::from_waker(Waker::noop());
        pin!(listener.notified()).poll(&mut cx).is_ready()
    };

    assert!(!notified());
    replacer.set(Arc::clone(&second));
    assert!(notified(), "a set");
    let (old, _) = block(&mut reader, &[]);
    assert!(notified(), "the table was taken");
    block(&mut reader, &[old]);
    assert!(!notified(), "nothing changed");
    replacer.set(Arc::clone(&third));
    assert!(notified(), "a set");
    let (_, value) = block(&mut reader, &[old]);
    assert!(notified(), "the table was taken");
    assert_eq!(value, 3);
    block(&mut reader, &[old]);
    assert!(!notified(), "nothing changed");
    block(&mut reader, &[]);
    assert!(notified(), "the last voice of an old value ended");
}

/// Offline, no work has to run: a value set before a block is the block's.
#[test]
fn offline_a_value_set_before_a_block_sounds_in_it() {
    let [first, second, third] = [1, 2, 3].map(Arc::new);
    let (source, replacer) = PlaceSource::new(Arc::clone(&first));
    let base = RenderConfig::default();
    let config = RenderConfig::new(base.sample_rate(), base.max_block(), RenderMode::Offline);
    let mut collector = Collector::new();
    let mut cx = PrepareContext::new(&config, &mut collector);
    let mut reader = source.reader(&mut cx, NonZeroUsize::MIN).unwrap();
    let value = |reader: &mut PlaceReader<u32>| {
        let value = reader.read(Frame::ZERO, |table| table.get(table.current()).map(|v| **v));
        reader.report_sounding_places([].into_iter());
        value
    };
    replacer.set(Arc::clone(&second));
    replacer.set(Arc::clone(&third));
    assert_eq!(
        value(&mut reader),
        Some(2),
        "the last table was not reported"
    );
    assert_eq!(value(&mut reader), Some(3));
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

/// A value let go and set again before it was dropped is kept.
#[test]
fn a_value_set_again_is_kept() {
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
    serve(&mut rig.work);
    block(&mut reader, &[]);
    assert!(rig.kept(&first));
    assert!(
        rig.work
            .values_in_use()
            .iter()
            .any(|kept| Arc::ptr_eq(kept, &first))
    );
}

/// A list brought up to the kept values has the newest at its end, though its place is not the
/// last one, and keeps the order of those it had.
#[test]
fn a_list_of_kept_values_takes_new_ones_at_its_end() {
    let [first, second, third] = [1, 2, 3].map(Arc::new);
    let mut rig = Rig::new(&first);
    let mut reader = rig.reader(2).unwrap();
    let mut list = Vec::new();
    let (old, _) = block(&mut reader, &[]);
    assert!(rig.work.update_values_in_use(&mut list));
    assert_eq!(list, [Arc::clone(&first)]);

    // A voice keeps the first, and the second is let in beside it.
    rig.replacer.set(Arc::clone(&second));
    let (new, _) = block(&mut reader, &[old]);
    assert!(rig.work.update_values_in_use(&mut list));
    assert_eq!(list, [Arc::clone(&first), Arc::clone(&second)]);
    assert!(!rig.work.update_values_in_use(&mut list));

    // The first's voice ends, so the third goes to its place, ahead of the second's.
    block(&mut reader, &[new]);
    serve(&mut rig.work);
    block(&mut reader, &[new]);
    rig.replacer.set(Arc::clone(&third));
    block(&mut reader, &[new]);
    assert!(rig.work.update_values_in_use(&mut list));
    assert_eq!(list, [second, third]);
}
