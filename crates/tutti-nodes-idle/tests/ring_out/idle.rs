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
