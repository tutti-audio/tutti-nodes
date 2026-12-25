//! A value lent to one processor at a time, and had back when it drops.

use assert_no_alloc::assert_no_alloc;
use tutti_nodes_control::{Handoff, ProcessorAlive};

#[test]
fn one_processor_has_the_value_at_a_time() {
    let mut handoff = Handoff::new(7);
    let mut first = handoff.lend(|_| {}).unwrap();
    // Refused before the processor has taken the value, and after.
    assert_eq!(handoff.lend(|_| {}).err(), Some(ProcessorAlive));
    assert_eq!(first.receive(|_| {}, |_, _| {}).copied(), Some(7));
    assert_eq!(handoff.lend(|_| {}).err(), Some(ProcessorAlive));
    drop(first);
    assert!(handoff.lend(|_| {}).is_ok());
}

/// What a processor left in the value is what the next one gets, readied by `begin`; taking it
/// and giving it back allocate and free nothing.
#[test]
fn the_next_processor_gets_the_value_as_left_and_readied() {
    let mut handoff = Handoff::new(vec![1]);
    let mut first = handoff.lend(|values| values.push(2)).unwrap();
    first.receive(|_| {}, |_, _| {}).expect("lent").truncate(1);
    assert_no_alloc(|| drop(first));
    let mut second = handoff.lend(|values| values.push(3)).unwrap();
    let got = assert_no_alloc(|| second.receive(|_| {}, |_, _| {}));
    assert_eq!(got.map(|values| values.as_slice()), Some([1, 3].as_slice()));
}
