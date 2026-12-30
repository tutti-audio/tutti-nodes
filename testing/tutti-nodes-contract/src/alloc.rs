//! The gate a test puts round a call of its own.

use tutti_graph_contract::Counting;

/// Runs `run` and checks that this thread allocated, grew and freed nothing in it.
///
/// The test binary installs [`Counting`] as its global allocator, as it does for
/// `process_does_not_allocate`.
///
/// # Panics
///
/// When `run` allocates or frees, or the binary has not installed [`Counting`], in which case
/// nothing could be seen.
pub fn allocates_nothing<R>(run: impl FnOnce() -> R) -> R {
    let probe = Counting::calls_on_this_thread();
    drop(std::hint::black_box(Box::new(0_u8)));
    assert_ne!(
        Counting::calls_on_this_thread(),
        probe,
        "the test binary has not installed Counting, so no allocation could be seen"
    );
    let before = Counting::calls_on_this_thread();
    let result = run();
    let calls = Counting::calls_on_this_thread() - before;
    assert_eq!(
        calls, 0,
        "the call allocated, grew or freed memory {calls} times"
    );
    result
}
