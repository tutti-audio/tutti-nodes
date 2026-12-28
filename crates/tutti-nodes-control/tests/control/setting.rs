//! A setting from its two sides: what `set` gives, what `get` answers and when `running` moves.

use std::future::Future;
use std::pin::pin;
use std::sync::Barrier;
use std::task::{Context, Waker};
use std::time::Duration;

use arc_lend::Collector;
use assert_no_alloc::assert_no_alloc;
use tutti_graph_node::tutti_rt_notify::{Listener, Notifiers, Tick};
use tutti_graph_node::{PrepareContext, RenderConfig};
use tutti_nodes_control::{PublishedValueReader, SetError, Setting};
use tutti_rt_seqlock::Generation;
use tutti_units::Frame;

/// What `prepare` of a node does: a new processor's side of `setting`.
fn prepare(setting: &Setting<u32>, collector: &mut Collector) -> PublishedValueReader<u32> {
    let config = RenderConfig::default();
    setting.reader(&mut PrepareContext::new(&config, collector))
}

/// One block: the value the processor plays.
fn block(reader: &mut PublishedValueReader<u32>) -> u32 {
    assert_no_alloc(|| {
        reader.has_new_value();
        reader.read(Frame::ZERO, |value| *value)
    })
}

#[test]
fn a_value_set_and_not_taken_is_pending_and_get_answers_it() {
    let (setting, mut collector) = (Setting::new(1), Collector::new());
    let number = setting.set(2);
    assert_eq!(setting.get(), 2);
    assert!(
        !setting.running().generation.has_reached(number),
        "no processor"
    );

    let mut reader = prepare(&setting, &mut collector);
    assert_eq!(reader.peek(|value| *value), 2);
    assert!(
        !setting.running().generation.has_reached(number),
        "no block"
    );
    assert!(reader.has_new_value(), "set before the processor was made");

    assert_eq!(block(&mut reader), 2);
    assert!(setting.running().generation.has_reached(number));
    assert!(!reader.has_new_value());
}

#[test]
fn running_moves_after_the_value_is_used() {
    let (setting, mut collector) = (Setting::new(1), Collector::new());
    let mut reader = prepare(&setting, &mut collector);
    assert!(!reader.has_new_value(), "the value it started with");
    let number = setting.set(2);
    assert!(reader.has_new_value());
    reader.read(Frame::ZERO, |_| {
        assert!(
            !setting.running().generation.has_reached(number),
            "still in use"
        )
    });
    assert!(setting.running().generation.has_reached(number));
}

#[test]
fn a_second_processor_neither_takes_running_back_nor_moves_it_early() {
    let (setting, mut collector) = (Setting::new(1), Collector::new());
    let mut first = prepare(&setting, &mut collector);
    let one = setting.set(2);
    block(&mut first);

    let mut second = prepare(&setting, &mut collector);
    assert_eq!(setting.running().generation, one, "preparing takes nothing");
    let two = setting.set(3);
    assert_eq!(setting.running().generation, one, "nobody took it");
    assert_eq!(block(&mut second), 3);
    assert_eq!(setting.running().generation, two);
    drop(second);
    assert_eq!(setting.running().generation, two);
}

/// The old processor is in a block with an older value while the new one takes a newer.
#[test]
fn a_processor_that_finishes_late_does_not_take_running_back() {
    let (setting, mut collector) = (Setting::new(1), Collector::new());
    let mut old = prepare(&setting, &mut collector);
    let mut new = prepare(&setting, &mut collector);
    setting.set(2);
    let mut latest = Generation::new(0);
    old.read(Frame::ZERO, |_| {
        latest = setting.set(3);
        block(&mut new);
    });
    assert_eq!(setting.running().generation, latest);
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
    assert_eq!(setting.running().generation, Generation::new(number));
}

/// The frame is that of the first block that used the value, also with two processors.
#[test]
fn running_says_the_first_frame_the_value_was_used_on() {
    let (setting, mut collector) = (Setting::new(1), Collector::new());
    let mut first = prepare(&setting, &mut collector);
    let at = |reader: &mut PublishedValueReader<u32>, frame| {
        reader.read(Frame::new(frame), |value| *value)
    };
    let since = || setting.running().since.get();
    at(&mut first, 64);
    assert_eq!(since(), 0, "the value it started with");
    let number = setting.set(2);
    at(&mut first, 128);
    at(&mut first, 192);
    assert_eq!((setting.running().generation, since()), (number, 128));
    // A second processor that reads the value later does not move the frame.
    let mut second = prepare(&setting, &mut collector);
    at(&mut second, 512);
    drop(first);
    assert_eq!(since(), 128);
    // Nor does what a gone processor ran get lost when the others go.
    let next = setting.set(3);
    at(&mut second, 640);
    drop(second);
    let _third = prepare(&setting, &mut collector);
    assert_eq!((setting.running().generation, since()), (next, 640));
}

#[test]
fn a_checked_setting_gives_back_what_it_refuses() {
    let setting = Setting::with_check(vec![1, 2], |new: &Vec<u32>, old: &Vec<u32>| {
        if new.len() == old.len() {
            Ok(())
        } else {
            Err(old.len())
        }
    });
    let number = setting.try_set(vec![3, 4]).unwrap();
    assert_eq!(
        setting.try_set(vec![5]),
        Err(SetError::RefusedByCheck {
            value: vec![5],
            reason: 2
        })
    );
    assert_eq!((setting.get(), setting.generation()), (vec![3, 4], number));
    assert_eq!(
        setting.set_if_unchanged(number, vec![6]),
        Err(SetError::RefusedByCheck {
            value: vec![6],
            reason: 2
        })
    );
}

/// What a file restores does not overwrite what was written while it was read.
#[test]
fn a_value_written_meanwhile_wins() {
    let setting = Setting::new(1);
    let seen = setting.generation();
    let restored = setting.set_if_unchanged(seen, 2).unwrap();
    assert_eq!((setting.get(), setting.generation()), (2, restored));
    let seen = restored;
    setting.set(3);
    let refused = setting.set_if_unchanged(seen, 4).unwrap_err();
    assert_eq!(refused.into_value(), 4);
    assert_eq!(setting.get(), 3);
}

/// Prepares a processor's side of `setting` whose node has background work, and returns it with
/// what says whether that work was notified since the last call.
fn prepare_with_work<E>(
    setting: &Setting<u32, E>,
    collector: &mut Collector,
) -> (PublishedValueReader<u32>, impl FnMut() -> bool + use<E>) {
    let (notifiers, tick): (Notifiers, Option<Tick>) = Notifiers::new();
    let mut tick = tick.expect("a thread can wait here");
    let handle = notifiers.handle();
    let config = RenderConfig::default();
    let mut cx = PrepareContext::new(&config, collector).with_notifiers(&handle);
    let reader = setting.reader(&mut cx);
    let (_, mut listener): (_, Listener) = cx.into_notifier().expect("the reader asked for it");
    let notified = move || {
        let _keep = &notifiers;
        tick.run_once(Duration::ZERO);
        let mut cx = Context::from_waker(Waker::noop());
        pin!(listener.notified()).poll(&mut cx).is_ready()
    };
    (reader, notified)
}

/// A node that reads a setting asks for nothing: its work is notified of each change.
#[test]
fn the_work_of_a_node_that_reads_a_setting_is_notified_of_each_set() {
    let below_ten = |new: &u32, _: &u32| if *new < 10 { Ok(()) } else { Err(()) };
    let setting = Setting::with_check(1_u32, below_ten);
    let mut collector = Collector::new();
    let (mut reader, mut notified) = prepare_with_work(&setting, &mut collector);

    assert!(!notified());
    let number = setting.clone().try_set(2).unwrap();
    assert!(notified(), "a set from a clone");
    assert!(setting.try_set(20).is_err());
    assert!(!notified(), "nothing was set");
    setting.set_if_unchanged(number, 3).unwrap();
    assert!(notified(), "a set if unchanged");
    // What the work and the processor do with it notifies nothing.
    let seen = reader.peek_with_generation(|value, generation| (*value, generation));
    assert_eq!(seen, (3, setting.generation()));
    block(&mut reader);
    assert!(!notified(), "reading it");

    let unchecked = Setting::new(1);
    let (_reader, mut notified) = prepare_with_work(&unchecked, &mut collector);
    unchecked.set(2);
    assert!(notified(), "a set");
}
