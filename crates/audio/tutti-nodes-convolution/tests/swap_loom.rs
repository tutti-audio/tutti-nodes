//! A `loom` model of the swap of a response: the shipped handle, slot and runner, whose atomics
//! are loom's under the flag (those of `arc-lend` and of the gauge that says what is applied).
//!
//! ```text
//! LOOM_MAX_PREEMPTIONS=3 cargo --config 'build.rustflags=["--cfg=loom"]' \
//!     test -p tutti-nodes-convolution --release --test swap_loom
//! ```
//!
//! The control thread publishes a response and then tries to publish a second while the audio
//! thread renders a constant through them, a fade spanning two blocks. Each response is one tap,
//! so every frame of the output names the gain in force. The model fails when a response is
//! applied before its fade has ended, or published while one is in flight: the convolver then
//! has no outgoing response for its fade and gives silence.
#![cfg(loom)]

use arc_lend::Collector;
use loom::thread;
use tutti_buffers::{Block, ChannelCount, Planes, PlanesMut};
use tutti_graph_node::{PrepareContext, RenderConfig};
use tutti_nodes_convolution::{
    Head, ImpulseResponse, Partitioning, PublishError, ResponseRunner, ResponseSlot, Swap,
};
use tutti_units::{SampleRate, Samples, Seconds};

/// The frames of a block, and of a fade, which spans two.
const BLOCK: usize = 4;
const FADE: usize = 6;

fn gain(gain: f64) -> ImpulseResponse<f64> {
    ImpulseResponse::new(
        &Planes::mono(&[gain]),
        SampleRate::HZ_48000,
        Partitioning {
            partition: Samples::new(BLOCK),
            head: Head::Direct,
        },
    )
    .unwrap()
}

/// One block of ones through the runner; silence where it refuses the call.
fn block(runner: &mut ResponseRunner<ImpulseResponse<f64>>, out: &mut Vec<f64>) {
    let input = [1.0; BLOCK];
    let mut output = [0.0; BLOCK];
    runner.process_block(Samples::ZERO, |lent| {
        let mut block = Block::new(Planes::mono(&input), PlanesMut::mono(&mut output)).unwrap();
        if lent.process(&mut block).is_err() {
            output = [0.0; BLOCK];
        }
    });
    out.extend(output);
}

#[test]
fn a_publish_is_faded_to_whole_and_the_next_waits_for_it() {
    loom::model(|| {
        let swap = Swap {
            longest: Samples::ZERO,
            fade: Seconds::new(FADE as f64 / 48_000.0),
        };
        let (mut slot, mut handle) =
            ResponseSlot::new(ChannelCount::MONO, gain(1.0), swap).unwrap();
        let mut runner = slot
            .prepare(&mut PrepareContext::new(
                &RenderConfig::default(),
                &mut Collector::new(),
            ))
            .unwrap();
        let mut out = Vec::new();
        // Sound before any publish, so the publishes fade.
        block(&mut runner, &mut out);

        let audio = thread::spawn(move || {
            for _ in 0..3 {
                block(&mut runner, &mut out);
            }
            (runner, out)
        });
        let first = handle.publish(gain(0.5)).unwrap();
        let mut next = gain(0.25);
        let mut second = None;
        for _ in 0..2 {
            match handle.publish(next) {
                Ok(generation) => {
                    second = Some(generation);
                    break;
                }
                Err(PublishError::Pending(back)) => next = back,
                Err(other) => panic!("refused: {other}"),
            }
            thread::yield_now();
        }
        if second.is_some() {
            assert!(handle.applied().has_reached(first));
        }
        let (mut runner, mut out) = audio.join().unwrap();

        // Two more fades' worth of blocks, and the second publish if it has not gone in.
        for _ in 0..3 {
            block(&mut runner, &mut out);
        }
        let second = second.unwrap_or_else(|| handle.publish(gain(0.25)).unwrap());
        for _ in 0..3 {
            block(&mut runner, &mut out);
        }

        assert!(handle.applied().has_reached(second));
        assert_eq!(out.last(), Some(&0.25));
        // One fade after the other: the gain only falls, by no more than a step of the first.
        let step = 0.5 / (FADE + 1) as f64 + 1e-12;
        for (n, pair) in out.windows(2).enumerate() {
            let fall = pair[0] - pair[1];
            assert!(
                (0.0..=step).contains(&fall),
                "frame {n}: the gain goes from {} to {}",
                pair[0],
                pair[1]
            );
        }
    });
}
