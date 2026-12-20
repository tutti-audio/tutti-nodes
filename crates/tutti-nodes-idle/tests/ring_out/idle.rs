use tutti_nodes_idle::Idle;
use tutti_units::{Samples, Tail};

const BLOCK: Samples = Samples::new(64);

#[test]
fn the_state_is_cleared_in_the_call_that_reports_and_in_no_other() {
    let mut idle = Idle::new(Tail::Finite(Samples::new(100)));
    let mut cleared = 0;
    assert!(!idle.rest(true, BLOCK, || cleared += 1));
    assert_eq!(cleared, 0, "64 frames are short of 100");
    assert!(idle.rest(true, BLOCK, || cleared += 1));
    assert_eq!(cleared, 1);
    assert!(!idle.rest(false, BLOCK, || cleared += 1));
    assert_eq!(cleared, 1, "a block with sound clears nothing");
}

#[test]
fn the_call_after_a_report_is_the_only_one_that_resumes() {
    let mut idle = Idle::new(Tail::None);
    assert!(!idle.resumed());
    assert!(idle.rest(true, BLOCK, || {}));
    assert!(idle.resumed());
    assert!(!idle.resumed());
    assert!(!idle.rest(false, BLOCK, || {}));
    assert!(!idle.resumed(), "no report, no resumption");
}

#[test]
fn a_report_that_goes_on_resumes_after_each_call() {
    let mut idle = Idle::new(Tail::None);
    for _ in 0..3 {
        assert!(idle.rest(true, BLOCK, || {}));
        assert!(idle.resumed());
    }
}

#[test]
fn a_new_tail_measures_the_count_so_far() {
    let mut idle = Idle::new(Tail::Unbounded);
    assert!(!idle.rest(true, BLOCK, || {}));
    idle.set_tail(Tail::Finite(Samples::new(64)));
    assert!(idle.rest(true, BLOCK, || {}));
}

#[test]
fn a_tail_that_grows_after_a_report_does_not_take_it_back() {
    let mut idle = Idle::new(Tail::Finite(Samples::new(100)));
    assert!(!idle.rest(true, BLOCK, || {}));
    assert!(idle.rest(true, BLOCK, || {}));
    // A cell moved and the dsp now states a tail far past the silence counted.
    idle.set_tail(Tail::Finite(Samples::new(10_000)));
    assert!(idle.rest(true, BLOCK, || {}), "the node stays idle");
    idle.set_tail(Tail::Unbounded);
    assert!(idle.rest(true, BLOCK, || {}), "whatever the tail grows to");
}

#[test]
fn a_block_with_sound_ends_the_latch_and_the_next_tail_applies() {
    let mut idle = Idle::new(Tail::None);
    assert!(idle.rest(true, BLOCK, || {}));
    idle.set_tail(Tail::Finite(Samples::new(500)));
    assert!(idle.rest(true, BLOCK, || {}), "ignored while latched");
    assert!(!idle.rest(false, BLOCK, || {}));
    idle.set_tail(Tail::Finite(Samples::new(500)));
    for _ in 0..7 {
        assert!(!idle.rest(true, BLOCK, || {}), "the longer tail counts now");
    }
    assert!(idle.rest(true, BLOCK, || {}), "512 frames cover 500");
}

#[test]
fn a_tail_set_before_any_report_applies_at_once() {
    let mut idle = Idle::new(Tail::None);
    idle.set_tail(Tail::Finite(Samples::new(100)));
    assert!(!idle.rest(true, BLOCK, || {}));
    idle.set_tail(Tail::Finite(Samples::new(10)));
    assert!(
        idle.rest(true, BLOCK, || {}),
        "a shorter tail applies while ringing"
    );
}
