//! [`Scheduler`].

use assert_no_alloc::assert_no_alloc;
use tutti_midi_effects::{Scheduler, SchedulerFull};
use tutti_units::{Frame, Losses};

fn at(frame: u64) -> Frame {
    Frame::new(frame)
}

#[test]
fn events_come_out_by_frame_and_one_frame_in_the_order_pushed() {
    let mut scheduler = Scheduler::new(64);
    let mut out = Vec::with_capacity(64);
    assert_no_alloc(|| {
        // Twelve events on each of three frames, the frames pushed in turn.
        for n in 0..36_u32 {
            scheduler.push(at([30, 10, 20][n as usize % 3]), n).unwrap();
        }
        while let Some(due) = scheduler.pop_before(at(100)) {
            out.push(due);
        }
    });
    let of = |frame, first: u32| (0..12).map(move |i| (at(frame), first + 3 * i));
    let expected: Vec<_> = of(10, 1).chain(of(20, 2)).chain(of(30, 0)).collect();
    assert_eq!(out, expected);
}

#[test]
fn a_span_takes_what_is_due_before_its_end_and_what_is_late() {
    let mut scheduler = Scheduler::new(4);
    scheduler.push(at(64), 'b').unwrap();
    scheduler.push(at(63), 'a').unwrap();
    assert_eq!(scheduler.next_frame(), Some(at(63)));
    assert_eq!(scheduler.pop_before(at(64)), Some((at(63), 'a')));
    assert_eq!(scheduler.pop_before(at(64)), None);
    scheduler.push(at(5), 'c').unwrap();
    assert_eq!(scheduler.pop_before(at(128)), Some((at(5), 'c')));
    assert_eq!(scheduler.pop_before(at(128)), Some((at(64), 'b')));
    assert!(scheduler.is_empty());
}

#[test]
fn a_push_past_the_capacity_gives_the_event_back_and_is_counted() {
    let mut scheduler = Scheduler::new(2);
    scheduler.push(at(2), 1).unwrap();
    scheduler.push(at(3), 2).unwrap();
    assert_no_alloc(|| {
        assert_eq!(scheduler.push(at(1), 3), Err(SchedulerFull(3)));
    });
    assert_eq!(
        (scheduler.len(), scheduler.losses()),
        (2, Losses::refused(1))
    );
    assert_eq!(scheduler.pop_before(at(10)), Some((at(2), 1)));
    scheduler.push(at(1), 4).unwrap();
    assert_eq!(scheduler.next_frame(), Some(at(1)));
    scheduler.clear();
    assert_eq!(scheduler.next_frame(), None);
    assert_eq!(scheduler.capacity(), 2);
}
