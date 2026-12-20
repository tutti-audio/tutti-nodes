use core::cell::Cell;
use tutti_nodes_idle::Idle;
use tutti_units::{Frame, Samples, Tail};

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

#[test]
fn the_frames_skipped_are_the_distance_from_the_end_of_the_call_that_reported() {
    let mut idle = Idle::new(Tail::None);
    assert_eq!(idle.skipped(Frame::new(0), BLOCK), Samples::ZERO);
    assert!(idle.rest(true, BLOCK, || {}));
    // The renderer skipped three blocks of 64: the next call starts at 256.
    assert_eq!(idle.skipped(Frame::new(256), BLOCK), Samples::new(192));
}

#[test]
fn a_call_that_follows_a_call_that_did_not_report_skipped_nothing() {
    let mut idle = Idle::new(Tail::Unbounded);
    assert_eq!(idle.skipped(Frame::new(0), BLOCK), Samples::ZERO);
    assert!(!idle.rest(true, BLOCK, || {}));
    assert_eq!(idle.skipped(Frame::new(64), BLOCK), Samples::ZERO);
    assert!(!idle.rest(false, BLOCK, || {}));
    assert_eq!(
        idle.skipped(Frame::new(10_000), BLOCK),
        Samples::ZERO,
        "a jump of the frame counter with no report before it is not a skip",
    );
}

#[test]
fn a_report_that_goes_on_skips_nothing_between_calls_that_follow_each_other() {
    let mut idle = Idle::new(Tail::None);
    assert_eq!(idle.skipped(Frame::new(0), BLOCK), Samples::ZERO);
    assert!(idle.rest(true, BLOCK, || {}));
    assert_eq!(idle.skipped(Frame::new(64), BLOCK), Samples::ZERO);
    assert!(idle.rest(true, BLOCK, || {}));
    assert_eq!(idle.skipped(Frame::new(128), BLOCK), Samples::ZERO);
}

#[test]
fn a_tail_to_60_db_counts_to_120_db_as_twice_and_the_others_are_kept() {
    assert_eq!(
        Idle::from_60_db(Tail::Finite(Samples::new(300))),
        Tail::Finite(Samples::new(600)),
    );
    for tail in [Tail::None, Tail::Unbounded, Tail::Unknown] {
        assert_eq!(Idle::from_60_db(tail), tail);
    }
    assert_eq!(
        Idle::from_60_db(Tail::Finite(Samples::new(usize::MAX))),
        Tail::Finite(Samples::new(usize::MAX)),
        "a count that does not double saturates",
    );
}

/// A runner that says whether it is at rest, counting what it is asked and how often it is cleared.
struct Runner {
    rests: bool,
    asked: Cell<u32>,
    cleared: u32,
}

impl Runner {
    fn new(rests: bool) -> Self {
        Self {
            rests,
            asked: Cell::new(0),
            cleared: 0,
        }
    }
}

/// One call of `idle` over `runner`, at rest as `runner` says.
fn call(idle: &mut Idle, quiet: bool, runner: &mut Runner) -> bool {
    idle.rest_at(
        quiet,
        BLOCK,
        runner,
        |runner| {
            runner.asked.set(runner.asked.get() + 1);
            runner.rests
        },
        |runner| runner.cleared += 1,
    )
}

#[test]
fn a_runner_at_rest_reports_without_clearing_and_a_runner_not_at_rest_does_not() {
    let mut idle = Idle::new(Tail::Unknown);
    let mut runner = Runner::new(false);
    assert!(!call(&mut idle, true, &mut runner));
    runner.rests = true;
    assert!(call(&mut idle, true, &mut runner));
    assert_eq!(
        runner.cleared, 0,
        "the runner rests where the silence leaves it"
    );
    assert!(idle.resumed());
}

#[test]
fn a_block_with_sound_reports_nothing_even_for_a_runner_at_rest() {
    let mut idle = Idle::new(Tail::Unknown);
    let mut runner = Runner::new(true);
    assert!(!call(&mut idle, false, &mut runner));
    assert_eq!(runner.asked.get(), 0, "a block with sound does not ask");
    assert!(!idle.resumed());
}

#[test]
fn a_report_at_rest_is_not_taken_back_by_a_runner_that_moved_after_it() {
    let mut idle = Idle::new(Tail::Unknown);
    let mut runner = Runner::new(true);
    assert!(call(&mut idle, true, &mut runner));
    runner.rests = false;
    assert!(call(&mut idle, true, &mut runner), "the node stays idle");
    assert_eq!(runner.asked.get(), 1, "the runner is not asked again");
    assert!(!call(&mut idle, false, &mut runner));
    assert!(
        !call(&mut idle, true, &mut runner),
        "a block with sound ends the latch"
    );
}

#[test]
fn a_ring_out_that_runs_first_clears_and_reports_whatever_the_runner_says() {
    let mut idle = Idle::new(Tail::Finite(Samples::new(64)));
    let mut runner = Runner::new(false);
    assert!(call(&mut idle, true, &mut runner));
    assert_eq!(runner.cleared, 1);
    assert_eq!(runner.asked.get(), 0, "the ring-out has said enough");
}

#[test]
fn the_frames_skipped_at_rest_are_the_gap_after_a_runner_report_and_none_after_a_clear() {
    let mut idle = Idle::new(Tail::Unknown);
    let mut runner = Runner::new(true);
    assert_eq!(idle.skipped_at_rest(Frame::new(0), BLOCK), Samples::ZERO);
    assert!(call(&mut idle, true, &mut runner));
    assert_eq!(
        idle.skipped_at_rest(Frame::new(256), BLOCK),
        Samples::new(192)
    );
    let mut idle = Idle::new(Tail::None);
    let mut runner = Runner::new(false);
    assert_eq!(idle.skipped_at_rest(Frame::new(0), BLOCK), Samples::ZERO);
    assert!(call(&mut idle, true, &mut runner));
    assert_eq!(
        idle.skipped_at_rest(Frame::new(256), BLOCK),
        Samples::ZERO,
        "the clear put the phase at its start"
    );
    assert_eq!(
        idle.skipped(Frame::new(320), BLOCK),
        Samples::ZERO,
        "no gap between calls"
    );
}
