//! A setting from its two sides: what `set` gives, what `get` answers and when `applied` moves.

use std::sync::Barrier;

use arc_lend::Collector;
use assert_no_alloc::assert_no_alloc;
use tutti_graph_node::{PrepareContext, RenderConfig};
use tutti_nodes_control::{Published, Setting};
use tutti_rt_seqlock::Generation;

/// What `prepare` of a node does: a new processor's side of `setting`.
fn prepare(setting: &Setting<u32>, collector: &mut Collector) -> Published<u32> {
    let config = RenderConfig::default();
    setting.reader(&mut PrepareContext::new(&config, collector))
}

/// One block: the value the processor plays.
fn block(reader: &mut Published<u32>) -> u32 {
    assert_no_alloc(|| {
        reader.written();
        reader.read(|value| *value)
    })
}

#[test]
fn a_value_set_and_not_taken_is_pending_and_get_answers_it() {
    let (setting, mut collector) = (Setting::new(1), Collector::new());
    let number = setting.set(2);
    assert_eq!(setting.get(), 2);
    assert!(!setting.applied().has_reached(number), "no processor");

    let mut reader = prepare(&setting, &mut collector);
    assert_eq!(reader.peek(|value| *value), 2);
    assert!(!setting.applied().has_reached(number), "no block");
    assert!(reader.written(), "set before the processor was made");

    assert_eq!(block(&mut reader), 2);
    assert!(setting.applied().has_reached(number));
    assert!(!reader.written());
}

#[test]
fn applied_moves_after_the_value_is_used() {
    let (setting, mut collector) = (Setting::new(1), Collector::new());
    let mut reader = prepare(&setting, &mut collector);
    assert!(!reader.written(), "the value it started with");
    let number = setting.set(2);
    assert!(reader.written());
    reader.read(|_| assert!(!setting.applied().has_reached(number), "still in use"));
    assert!(setting.applied().has_reached(number));
}

#[test]
fn a_second_processor_neither_takes_applied_back_nor_moves_it_early() {
    let (setting, mut collector) = (Setting::new(1), Collector::new());
    let mut first = prepare(&setting, &mut collector);
    let one = setting.set(2);
    block(&mut first);

    let mut second = prepare(&setting, &mut collector);
    assert_eq!(setting.applied(), one, "preparing takes nothing");
    let two = setting.set(3);
    assert_eq!(setting.applied(), one, "nobody took it");
    assert_eq!(block(&mut second), 3);
    assert_eq!(setting.applied(), two);
    drop(second);
    assert_eq!(setting.applied(), two);
}

/// The old processor is in a block with an older value while the new one takes a newer.
#[test]
fn a_processor_that_finishes_late_does_not_take_applied_back() {
    let (setting, mut collector) = (Setting::new(1), Collector::new());
    let mut old = prepare(&setting, &mut collector);
    let mut new = prepare(&setting, &mut collector);
    setting.set(2);
    let mut latest = Generation::new(0);
    old.read(|_| {
        latest = setting.set(3);
        block(&mut new);
    });
    assert_eq!(setting.applied(), latest);
}

#[test]
fn two_threads_that_set_agree_on_the_value_and_its_number() {
    const EACH: u32 = 2_000;
    let (setting, mut collector) = (Setting::new(0), Collector::new());
    let mut reader = prepare(&setting, &mut collector);
    let start = Barrier::new(2);
    let mut sets: Vec<(u32, u32)> = std::thread::scope(|scope| {
        let threads = [1, 1 + EACH].map(|first| {
            let (setting, start) = (setting.clone(), &start);
            scope.spawn(move || {
                start.wait();
                (first..first + EACH)
                    .map(|value| (setting.set(value).get(), value))
                    .collect::<Vec<_>>()
            })
        });
        threads
            .into_iter()
            .flat_map(|thread| thread.join().unwrap())
            .collect()
    });
    sets.sort_unstable();
    let numbers: Vec<u32> = sets.iter().map(|&(number, _)| number).collect();
    assert_eq!(numbers, (1..=2 * EACH).collect::<Vec<_>>(), "one order");
    let &(number, value) = sets.last().unwrap();
    assert_eq!(setting.get(), value);
    assert_eq!(block(&mut reader), value);
    assert_eq!(setting.applied(), Generation::new(number));
}
