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
    assert!(!idle.take_resumed());
    assert!(idle.rest(true, BLOCK, || {}));
    assert!(idle.take_resumed());
    assert!(!idle.take_resumed());
    assert!(!idle.rest(false, BLOCK, || {}));
    assert!(!idle.take_resumed(), "no report, no resumption");
}

#[test]
fn a_report_that_goes_on_resumes_after_each_call() {
    let mut idle = Idle::new(Tail::None);
    for _ in 0..3 {
        assert!(idle.rest(true, BLOCK, || {}));
        assert!(idle.take_resumed());
    }
}

/// States `tail` and counts a silent block of 64, as a node does in a quiet call.
fn rest_quietly(idle: &mut Idle, tail: Tail) -> bool {
    idle.set_tail(tail);
    idle.rest(true, BLOCK, || {})
}

const fn finite_tail(frames: usize) -> Tail {
    Tail::Finite(Samples::new(frames))
}

#[test]
fn a_tail_that_was_unknown_counts_from_the_end_of_the_first_call_that_states_it() {
    for unproven in [Tail::Unknown, Tail::Unbounded] {
        let mut idle = Idle::new(Tail::Unknown);
        for _ in 0..10 {
            assert!(!rest_quietly(&mut idle, unproven));
        }
        // 640 silent frames have passed, far past 100, and none of them counts.
        assert!(
            !rest_quietly(&mut idle, finite_tail(100)),
            "the first finite call"
        );
        assert!(
            !rest_quietly(&mut idle, finite_tail(100)),
            "64 frames of 100"
        );
        assert!(
            rest_quietly(&mut idle, finite_tail(100)),
            "128 frames cover 100"
        );
    }
}

#[test]
fn a_tail_that_shortens_counts_again_and_one_that_grows_keeps_the_count() {
    let mut idle = Idle::new(Tail::Unknown);
    for _ in 0..4 {
        assert!(!rest_quietly(&mut idle, finite_tail(1_000)));
    }
    assert!(
        !rest_quietly(&mut idle, finite_tail(100)),
        "the first call of the shorter"
    );
    assert!(
        !rest_quietly(&mut idle, finite_tail(100)),
        "64 frames of 100"
    );
    assert!(
        rest_quietly(&mut idle, finite_tail(100)),
        "128 frames cover 100"
    );

    let mut idle = Idle::new(Tail::Unknown);
    for _ in 0..4 {
        assert!(!rest_quietly(&mut idle, finite_tail(1_000)));
    }
    assert!(
        !rest_quietly(&mut idle, finite_tail(380)),
        "a shorter figure counts again"
    );
    for _ in 0..3 {
        assert!(!rest_quietly(&mut idle, finite_tail(380)));
    }
    let mut idle = Idle::new(Tail::Unknown);
    for _ in 0..4 {
        assert!(!rest_quietly(&mut idle, finite_tail(300)));
    }
    assert!(
        rest_quietly(&mut idle, finite_tail(320)),
        "256 counted frames and 64 cover 320"
    );
}

#[test]
fn a_tail_stated_as_unknown_in_a_call_with_sound_counts_from_the_second_silent_call() {
    let mut idle = Idle::new(Tail::Unknown);
    assert!(!idle.rest(false, BLOCK, || {}));
    idle.set_tail(Tail::Unknown);
    assert!(
        !rest_quietly(&mut idle, finite_tail(10)),
        "the first silent call"
    );
    assert!(rest_quietly(&mut idle, finite_tail(10)));
}

#[test]
fn a_runner_at_rest_reports_in_the_first_call_of_a_tail_that_was_unknown() {
    let mut idle = Idle::new(Tail::Unknown);
    let mut runner = Runner::new(false);
    for _ in 0..4 {
        assert!(!call(&mut idle, true, &mut runner));
    }
    idle.set_tail(finite_tail(100));
    assert!(
        !call(&mut idle, true, &mut runner),
        "the tail counts from here"
    );
    runner.rests = true;
    assert!(call(&mut idle, true, &mut runner));
    assert_eq!(runner.cleared, 0, "the rest came first");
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
        !idle.rest(true, BLOCK, || {}),
        "the call that first states a shorter tail does not count"
    );
    assert!(idle.rest(true, BLOCK, || {}));
}

#[test]
fn the_frames_before_a_first_call_are_skipped_from_frame_0_and_the_call_is_resumed() {
    let mut idle = Idle::new(Tail::Unbounded);
    assert_eq!(
        idle.start_block(Frame::new(1_003), BLOCK),
        Samples::new(1_003)
    );
    assert!(idle.take_resumed());
    assert!(!idle.rest(false, BLOCK, || {}));
    assert_eq!(idle.start_block(Frame::new(1_067), BLOCK), Samples::ZERO);
    assert!(!idle.take_resumed());
}

#[test]
fn a_first_call_at_frame_0_skipped_nothing_and_is_not_resumed() {
    let mut idle = Idle::new(Tail::None);
    assert_eq!(idle.start_block(Frame::new(0), BLOCK), Samples::ZERO);
    assert!(!idle.take_resumed());
}

#[test]
fn the_frames_skipped_are_the_distance_from_the_end_of_the_call_that_reported() {
    let mut idle = Idle::new(Tail::None);
    assert_eq!(idle.start_block(Frame::new(0), BLOCK), Samples::ZERO);
    assert!(idle.rest(true, BLOCK, || {}));
    // The renderer skipped three blocks of 64: the next call starts at 256.
    assert_eq!(idle.start_block(Frame::new(256), BLOCK), Samples::new(192));
}

#[test]
fn a_call_that_follows_a_call_that_did_not_report_skipped_nothing() {
    let mut idle = Idle::new(Tail::Unbounded);
    assert_eq!(idle.start_block(Frame::new(0), BLOCK), Samples::ZERO);
    assert!(!idle.rest(true, BLOCK, || {}));
    assert_eq!(idle.start_block(Frame::new(64), BLOCK), Samples::ZERO);
    assert!(!idle.rest(false, BLOCK, || {}));
    assert_eq!(
        idle.start_block(Frame::new(10_000), BLOCK),
        Samples::ZERO,
        "a jump of the frame counter with no report before it is not a skip",
    );
}

#[test]
fn a_report_that_goes_on_skips_nothing_between_calls_that_follow_each_other() {
    let mut idle = Idle::new(Tail::None);
    assert_eq!(idle.start_block(Frame::new(0), BLOCK), Samples::ZERO);
    assert!(idle.rest(true, BLOCK, || {}));
    assert_eq!(idle.start_block(Frame::new(64), BLOCK), Samples::ZERO);
    assert!(idle.rest(true, BLOCK, || {}));
    assert_eq!(idle.start_block(Frame::new(128), BLOCK), Samples::ZERO);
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
    idle.rest_runner(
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
    assert!(idle.take_resumed());
}

#[test]
fn a_block_with_sound_reports_nothing_even_for_a_runner_at_rest() {
    let mut idle = Idle::new(Tail::Unknown);
    let mut runner = Runner::new(true);
    assert!(!call(&mut idle, false, &mut runner));
    assert_eq!(runner.asked.get(), 0, "a block with sound does not ask");
    assert!(!idle.take_resumed());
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
fn a_ring_out_clears_the_runner_once_and_the_silent_calls_after_it_clear_nothing() {
    let mut idle = Idle::new(Tail::Finite(Samples::new(64)));
    let mut runner = Runner::new(false);
    assert!(call(&mut idle, true, &mut runner));
    assert_eq!(runner.cleared, 1);
    assert_eq!(runner.asked.get(), 0, "the ring-out has said enough");
    for _ in 0..3 {
        assert!(call(&mut idle, true, &mut runner));
    }
    assert_eq!(runner.cleared, 1, "one clear for the whole report");
    assert!(!call(&mut idle, false, &mut runner));
    assert!(
        call(&mut idle, true, &mut runner),
        "a tail that has run again"
    );
    assert_eq!(runner.cleared, 2);
}

#[test]
fn the_frames_skipped_after_a_report_that_cleared_once_are_the_gap_between_calls() {
    let mut idle = Idle::new(Tail::None);
    let mut runner = Runner::new(false);
    assert_eq!(idle.start_block(Frame::new(0), BLOCK), Samples::ZERO);
    assert!(call(&mut idle, true, &mut runner));
    assert_eq!(idle.start_block(Frame::new(256), BLOCK), Samples::new(192));
    assert!(call(&mut idle, true, &mut runner));
    assert_eq!(idle.start_block(Frame::new(320), BLOCK), Samples::ZERO);
}

#[test]
fn a_call_is_the_first_until_skipped_has_counted_it() {
    let mut idle = Idle::new(Tail::None);
    assert!(idle.is_first_call());
    let _ = idle.start_block(Frame::new(128), BLOCK);
    assert!(!idle.is_first_call());
}

#[test]
fn a_report_that_a_value_moved_ends_is_made_again_by_the_runners_word_and_never_clears() {
    let mut idle = Idle::new(Tail::None);
    let (mut cleared, at_rest) = (0, Cell::new(false));
    let mut call = |idle: &mut Idle| {
        idle.rest_runner(true, BLOCK, &mut cleared, |_| at_rest.get(), |n| *n += 1)
    };
    assert!(call(&mut idle), "the tail has run");
    idle.end_report();
    assert!(!call(&mut idle), "the runner is not at rest");
    assert!(!call(&mut idle), "though the tail ran long ago");
    at_rest.set(true);
    assert!(call(&mut idle));
    at_rest.set(false);
    assert!(call(&mut idle), "the report stands again");
    assert_eq!(cleared, 1, "cleared by the first report only");
}

#[test]
fn a_call_with_sound_after_a_value_moved_counts_the_tail_again() {
    let mut idle = Idle::new(Tail::None);
    let mut cleared = 0;
    let mut call = |idle: &mut Idle, quiet| {
        idle.rest_runner(quiet, BLOCK, &mut cleared, |_| false, |n| *n += 1)
    };
    assert!(call(&mut idle, true));
    idle.end_report();
    assert!(!call(&mut idle, false));
    assert!(call(&mut idle, true), "the tail reports, as at first");
    assert_eq!(cleared, 2);
}

#[test]
fn moved_says_nothing_where_no_report_stands() {
    let mut idle = Idle::new(Tail::Finite(Samples::new(64)));
    let mut cleared = 0;
    idle.end_report();
    assert!(idle.rest_runner(true, BLOCK, &mut cleared, |_| false, |n| *n += 1));
    assert_eq!(cleared, 1);
}

#[test]
fn a_ramp_awaited_keeps_the_call_from_clearing_and_the_frames_still_count() {
    for at_rest in [false, true] {
        let mut idle = Idle::new(Tail::Finite(Samples::new(64)));
        let mut cleared = 0;
        idle.set_ramping(true);
        assert!(!idle.rest_runner(true, BLOCK, &mut cleared, |_| at_rest, |n| *n += 1));
        assert_eq!(cleared, 0, "at rest by its own word: {at_rest}");
        // Said for one call only; the 64 frames counted under it cover the tail.
        assert!(idle.rest_runner(true, Samples::new(1), &mut cleared, |_| false, |n| *n += 1));
        assert_eq!(cleared, 1);
    }
    let mut idle = Idle::new(Tail::None);
    let mut cleared = 0;
    idle.set_ramping(true);
    assert!(!idle.rest(true, BLOCK, || cleared += 1));
    assert!(idle.rest(true, BLOCK, || cleared += 1));
    assert_eq!(cleared, 1);
}

#[test]
fn a_ramp_awaited_after_a_value_moved_keeps_the_report_back() {
    let mut idle = Idle::new(Tail::None);
    let mut runner = 0;
    let mut call =
        |idle: &mut Idle| idle.rest_runner(true, BLOCK, &mut runner, |_| true, |n| *n += 1);
    assert!(call(&mut idle));
    idle.end_report();
    idle.set_ramping(true);
    assert!(!call(&mut idle));
    assert!(call(&mut idle));
}
