//! `frames_to_rest`: the frames a runner takes to say it is at rest after an impulse.

use tutti_buffers::{Block, ChannelCount};
use tutti_nodes_contract::frames_to_rest;

/// What a runner of a few chunks saw: the sum of its input of each chunk, and the chunks run.
#[derive(Default)]
struct Seen {
    sums: Vec<f64>,
}

#[test]
fn the_count_is_the_chunks_run_until_the_runner_is_at_rest_and_the_impulse_enters_the_first() {
    let mut seen = Seen::default();
    let frames = frames_to_rest(
        &mut seen,
        ChannelCount::STEREO,
        ChannelCount::MONO,
        |seen, block: &mut Block<'_, f64>| {
            assert_eq!(block.frames().get(), 16);
            let (input, _) = block.split();
            seen.sums
                .push((0..2).map(|c| input.plane(c).iter().sum::<f64>()).sum());
        },
        |seen| seen.sums.len() == 5,
        1_000,
    );
    assert_eq!(frames, 5 * 16);
    // An impulse of 1 on each of the two channels in the first chunk, silence after it.
    assert_eq!(seen.sums, [2.0, 0.0, 0.0, 0.0, 0.0]);
}

#[test]
#[should_panic(expected = "not at rest after 48 frames")]
fn a_runner_that_never_rests_is_refused_at_the_limit() {
    let mut seen = Seen::default();
    let _ = frames_to_rest(
        &mut seen,
        ChannelCount::MONO,
        ChannelCount::MONO,
        |_, _: &mut Block<'_, f64>| {},
        |_| false,
        48,
    );
}
