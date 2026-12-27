//! A `loom` model of the swap of a response: the shipped handle, slot and runner, whose atomics
//! are loom's under the flag (those of `arc-lend` and of the gauge that says what is applied).
//!
//! ```text
//! LOOM_MAX_PREEMPTIONS=3 cargo --config 'build.rustflags=["--cfg=loom"]' \
//!     test -p tutti-nodes-convolution --release --test swap_loom
//! ```
//!
//! The control thread sets three responses while the audio thread renders a constant through them,
//! a fade spanning two blocks. Each response is one tap, so every frame of the output names the
//! gain in force. The model fails when the processor is on a response the handle no longer
//! publishes, or fades from one it was not on: the convolver then refuses the call, which gives
//! silence, or the gain jumps.
#![cfg(loom)]

use arc_lend::Collector;
use loom::thread;
use tutti_buffers::{Block, ChannelCount, Planes, PlanesMut};
use tutti_graph_node::{PrepareContext, RenderConfig};
use tutti_nodes_convolution::{
    Head, ImpulseResponse, Partitioning, ResponseRunner, ResponseSlot, SwapSettings,
};
use tutti_units::{Frame, SampleRate, Samples, Seconds};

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
    runner.process_block(Frame::ZERO, Samples::ZERO, |lent| {
        let mut block = Block::new(Planes::mono(&input), PlanesMut::mono(&mut output)).unwrap();
        if lent.process(&mut block).is_err() {
            output = [0.0; BLOCK];
        }
    });
    out.extend(output);
}

#[test]
fn every_fade_starts_where_the_last_ended_and_the_newest_response_is_reached() {
    loom::model(|| {
        let swap = SwapSettings {
            longest: Samples::ZERO,
            fade: Seconds::new(FADE as f64 / 48_000.0),
        };
        let (mut slot, handle) = ResponseSlot::new(ChannelCount::MONO, gain(1.0), swap).unwrap();
        let mut runner = slot
            .prepare(&mut PrepareContext::new(
                &RenderConfig::default(),
                &mut Collector::new(),
            ))
            .unwrap();
        let mut out = Vec::new();
        // Sound before any set, so the sets fade.
        block(&mut runner, &mut out);

        let audio = thread::spawn(move || {
            for _ in 0..3 {
                block(&mut runner, &mut out);
            }
            (runner, out)
        });
        for next in [0.5, 0.25] {
            handle.set(gain(next)).unwrap();
        }
        let newest = handle.set(gain(0.125)).unwrap();
        // This drops the earlier responses if the last one is applied.
        let _ = handle.running();
        let (mut runner, mut out) = audio.join().unwrap();
        // The rest of the fade under way, and of the one to the newest response.
        for _ in 0..5 {
            block(&mut runner, &mut out);
        }

        assert!(handle.running().generation.has_reached(newest));
        block(&mut runner, &mut out);
        assert_eq!(out.last(), Some(&0.125));
        // The gain only falls, by no more than a step of the longest fall there is.
        let step = 0.875 / (FADE + 1) as f64 + 1e-12;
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

#[test]
fn two_control_threads_and_a_release_leave_the_newest_response() {
    loom::model(|| {
        let swap = SwapSettings {
            longest: Samples::ZERO,
            fade: Seconds::ZERO,
        };
        let (mut slot, handle) = ResponseSlot::new(ChannelCount::MONO, gain(1.0), swap).unwrap();
        let mut runner = slot
            .prepare(&mut PrepareContext::new(
                &RenderConfig::default(),
                &mut Collector::new(),
            ))
            .unwrap();
        let mut out = Vec::new();
        block(&mut runner, &mut out);
        // Once this one is applied, the next `running` releases the first response.
        handle.set(gain(0.5)).unwrap();
        block(&mut runner, &mut out);

        let other = handle.clone();
        let loader = thread::spawn(move || other.set(gain(0.25)).unwrap());
        let audio = thread::spawn(move || {
            block(&mut runner, &mut out);
            (runner, out)
        });
        let _ = handle.running();
        let newest = loader.join().unwrap();
        let (mut runner, mut out) = audio.join().unwrap();
        block(&mut runner, &mut out);
        block(&mut runner, &mut out);
        assert!(handle.running().generation.has_reached(newest));
        assert_eq!(out.last(), Some(&0.25));
    });
}
