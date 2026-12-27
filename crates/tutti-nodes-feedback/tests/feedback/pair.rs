//! The pair: the delay figure, either order, two threads, the losses, the short delay, idle and
//! the allocation gate.

use crate::support::{Order, Rigs, Wide, bits, config, input_sample, output_frame};
use std::sync::Barrier;
use tutti_buffers::ChannelMap;
use tutti_graph_node::PrepareError;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_feedback::{DelayShorterThanBlock, PreviousProcessorAlive, feedback};
use tutti_units::Samples;

/// Frames the figures play.
const TOTAL: usize = 400;

/// The return plays `input_sample` of `delay` frames before, and silence for the first `delay` frames.
fn assert_delayed<F: Wide>(heard: &[Vec<F>], delay: usize, what: &str) {
    for (channel, plane) in heard.iter().enumerate() {
        assert_eq!(plane.len(), TOTAL);
        for (t, &x) in plane.iter().enumerate() {
            let want = match t.checked_sub(delay) {
                Some(then) => input_sample::<F>(channel, then as u64),
                None => F::SILENCE,
            };
            assert_eq!(bits(x), bits(want), "{what}: channel {channel}, frame {t}");
        }
    }
}

/// A pair of `delay` frames played in blocks of `block`, both orders.
fn assert_exact_delay<F: Wide>(map: ChannelMap, delay: usize, max_block: usize, block: usize) {
    for order in [Order::SendFirst, Order::ReturnFirst] {
        let mut rigs = Rigs::<F>::new(map, delay, max_block);
        let heard = rigs.play(order, block, TOTAL);
        assert_delayed(
            &heard,
            delay,
            &format!("{order:?}, delay {delay}, blocks of {block}"),
        );
        assert_eq!(rigs.losses.get(), Samples::ZERO);
    }
}

#[test]
fn the_return_is_the_send_delayed_by_exactly_the_delay_at_every_block_length() {
    for block in [1, 16, 17, 64] {
        assert_exact_delay::<f32>(ChannelMap::MONO, 64, 64, block);
        assert_exact_delay::<f64>(ChannelMap::MONO, 64, 64, block);
    }
}

#[test]
fn a_delay_longer_than_the_largest_block_is_exact_too() {
    for (delay, block) in [(100, 17), (100, 64), (129, 64), (65, 1)] {
        assert_exact_delay::<f64>(ChannelMap::MONO, delay, 64, block);
    }
}

#[test]
fn every_channel_of_a_stereo_pair_is_delayed_alone() {
    for block in [1, 16, 17, 64] {
        assert_exact_delay::<f32>(ChannelMap::STEREO, 70, 64, block);
        assert_exact_delay::<f64>(ChannelMap::STEREO, 70, 64, block);
    }
}

#[test]
fn the_two_halves_called_at_once_on_two_threads_play_the_same_bits() {
    let (delay, max_block, block) = (64, 64, 17);
    let Rigs {
        mut send,
        mut back,
        input,
        output,
        ..
    } = Rigs::<f64>::new(ChannelMap::MONO, delay, max_block);
    let barrier = Barrier::new(2);
    let heard = std::thread::scope(|scope| {
        let barrier = &barrier;
        let sender = scope.spawn(move || {
            let mut start = 0;
            while start < TOTAL {
                let frames = block.min(TOTAL - start);
                let mut planes = send.audio_input_mut(input);
                for (n, x) in planes.plane_mut(0)[..frames].iter_mut().enumerate() {
                    *x = input_sample(0, (start + n) as u64);
                }
                barrier.wait();
                send.run(Samples::new(frames), output_frame(start as u64))
                    .unwrap();
                start += frames;
            }
        });
        let receiver = scope.spawn(move || {
            let mut heard = Vec::new();
            let mut start = 0;
            while start < TOTAL {
                let frames = block.min(TOTAL - start);
                barrier.wait();
                back.run(Samples::new(frames), output_frame(start as u64))
                    .unwrap();
                heard.extend_from_slice(&back.audio_output(output).plane(0)[..frames]);
                start += frames;
            }
            heard
        });
        sender.join().unwrap();
        receiver.join().unwrap()
    });
    assert_delayed(&[heard], delay, "two threads");
}

/// The error a refused `prepare` carries.
fn refusal(error: PrepareError) -> DelayShorterThanBlock {
    match error {
        PrepareError::Failed(cause) => *cause
            .downcast::<DelayShorterThanBlock>()
            .expect("the cause is the named error"),
        other => panic!("prepare failed another way: {other}"),
    }
}

#[test]
fn a_delay_shorter_than_the_largest_block_is_refused_by_name_by_each_half() {
    let (mut send, mut back) =
        feedback::<f32>(ChannelMap::MONO, Samples::new(63)).expect("a delay");
    let want = DelayShorterThanBlock {
        delay: 63,
        max_block: 64,
    };
    assert_eq!(
        refusal(prepare_alone(&mut send, &config(64)).err().unwrap()),
        want
    );
    assert_eq!(
        refusal(prepare_alone(&mut back, &config(64)).err().unwrap()),
        want
    );
}

#[test]
fn a_delay_of_exactly_the_largest_block_is_accepted() {
    let (mut send, mut back) =
        feedback::<f32>(ChannelMap::MONO, Samples::new(64)).expect("a delay");
    assert!(prepare_alone(&mut send, &config(64)).is_ok());
    assert!(prepare_alone(&mut back, &config(64)).is_ok());
}

#[test]
fn a_delay_of_no_frames_is_refused() {
    let (mut send, _back) = feedback::<f32>(ChannelMap::MONO, Samples::ZERO).expect("a delay");
    assert_eq!(
        refusal(prepare_alone(&mut send, &config(1)).err().unwrap()),
        DelayShorterThanBlock {
            delay: 0,
            max_block: 1
        }
    );
}

#[test]
fn the_send_has_one_input_and_no_output_and_the_return_one_output_and_no_input() {
    let (mut send, mut back) =
        feedback::<f32>(ChannelMap::STEREO, Samples::new(64)).expect("a delay");
    let (ports, _) = prepare_alone(&mut send, &config(64)).unwrap();
    let inputs: Vec<_> = ports.audio_inputs().iter().map(|(_, map)| *map).collect();
    assert_eq!(inputs, [ChannelMap::STEREO]);
    assert!(ports.audio_outputs().is_empty());
    let (ports, _) = prepare_alone(&mut back, &config(64)).unwrap();
    let outputs: Vec<_> = ports.audio_outputs().iter().map(|(_, map)| *map).collect();
    assert_eq!(outputs, [ChannelMap::STEREO]);
    assert!(ports.audio_inputs().is_empty());
}

#[test]
fn the_delay_is_not_latency() {
    let (mut send, mut back) =
        feedback::<f32>(ChannelMap::MONO, Samples::new(64)).expect("a delay");
    let (send_ports, _) = prepare_alone(&mut send, &config(64)).unwrap();
    let (back_ports, _) = prepare_alone(&mut back, &config(64)).unwrap();
    assert_eq!(send_ports.latency().get(), Samples::ZERO);
    assert_eq!(back_ports.latency().get(), Samples::ZERO);
}

#[test]
fn a_pair_called_in_step_over_many_blocks_loses_nothing() {
    let mut rigs = Rigs::<f32>::new(ChannelMap::MONO, 64, 64);
    for (n, order) in [Order::SendFirst, Order::ReturnFirst]
        .into_iter()
        .cycle()
        .take(200)
        .enumerate()
    {
        rigs.block(order, (n * 5) as u64, 5);
    }
    assert_eq!(rigs.losses.get(), Samples::ZERO);
}

#[test]
fn a_return_called_more_often_than_its_send_plays_silence_and_counts_the_frames() {
    let mut rigs = Rigs::<f64>::new(ChannelMap::MONO, 64, 64);
    // Block 0 in step; the return then runs three blocks the send does not.
    rigs.block(Order::SendFirst, 0, 16);
    assert_eq!(rigs.losses.get(), Samples::ZERO);
    // The return is called for frame 16 while the send has been called for 16: in step.
    let heard = rigs.run_back(16, 16);
    assert!(heard[0].iter().all(|&x| bits(x) == bits(0.0)));
    assert_eq!(rigs.losses.get(), Samples::ZERO);
    // Now the return is two blocks past the send: out of step, silent, counted.
    for (lost, start) in [(1, 32), (2, 48), (3, 64)] {
        let heard = rigs.run_back(start, 16);
        assert!(
            heard[0].iter().all(|&x| bits(x) == bits(0.0)),
            "block at {start}"
        );
        assert_eq!(rigs.losses.get(), Samples::new(lost * 16));
    }
}

#[test]
fn a_send_called_more_often_than_its_return_skips_the_write_and_counts_the_frames() {
    let mut rigs = Rigs::<f64>::new(ChannelMap::MONO, 64, 64);
    rigs.block(Order::ReturnFirst, 0, 16);
    rigs.run_send(16, 16);
    assert_eq!(rigs.losses.get(), Samples::ZERO);
    rigs.run_send(32, 16);
    assert_eq!(rigs.losses.get(), Samples::new(16));
    rigs.run_send(48, 16);
    assert_eq!(rigs.losses.get(), Samples::new(32));
}

#[test]
fn halves_called_for_different_block_lengths_count_the_frames() {
    let mut rigs = Rigs::<f32>::new(ChannelMap::MONO, 64, 64);
    rigs.run_send(0, 16);
    rigs.run_back(0, 8);
    assert_eq!(rigs.losses.get(), Samples::new(8));
}

#[test]
fn a_return_whose_send_is_gone_plays_silence_and_counts_every_frame_after_the_first() {
    let (send, mut back) = feedback::<f32>(ChannelMap::MONO, Samples::new(64)).expect("a delay");
    let losses = back.losses();
    drop(send);
    let mut rig = NodeRig::prepare(&mut back, config(64)).unwrap();
    let [output] = rig.declaration().audio_outputs().indices().unwrap();
    for n in 0..4u64 {
        rig.run(Samples::new(16), output_frame(n * 16)).unwrap();
        assert!(
            rig.audio_output(output).plane(0)[..16]
                .iter()
                .all(|&x| bits(x) == bits(0.0))
        );
    }
    assert_eq!(losses.get(), Samples::new(48));
}

#[test]
fn a_prepare_starts_a_half_over_and_the_ring_with_it() {
    let (mut send, mut back) =
        feedback::<f64>(ChannelMap::MONO, Samples::new(64)).expect("a delay");
    Rigs::from_halves(&mut send, &mut back, 64).play(Order::SendFirst, 16, 200);
    // Both halves are prepared again: the return plays the delay's silence from its first frame.
    let mut rigs = Rigs::from_halves(&mut send, &mut back, 64);
    let heard = rigs.play(Order::SendFirst, 16, TOTAL);
    assert_delayed(&heard, 64, "after a second prepare");
    assert_eq!(rigs.losses.get(), Samples::ZERO);
}

#[test]
fn a_non_finite_sample_comes_out_once_and_latches_nothing() {
    let mut rigs = Rigs::<f32>::new(ChannelMap::MONO, 64, 64);
    // Block 0 carries a NaN at frame 7 and block 1 an infinity at frame 7; the return plays them
    // one delay later, in its blocks 1 and 2, and every other frame is the clean level.
    for (block, bad) in [(0u64, f32::NAN), (1, f32::INFINITY), (2, 0.0), (3, 0.0)] {
        let start = block * 64;
        {
            let mut planes = rigs.send.audio_input_mut(rigs.input);
            for (n, x) in planes.plane_mut(0)[..64].iter_mut().enumerate() {
                *x = if n == 7 && block < 2 {
                    bad
                } else {
                    input_sample(0, start + n as u64)
                };
            }
        }
        rigs.send
            .run(Samples::new(64), output_frame(start))
            .unwrap();
        let heard = rigs.run_back(start, 64);
        if block == 0 {
            continue;
        }
        let then = start - 64;
        for (n, &x) in heard[0].iter().enumerate() {
            if n == 7 && block < 3 {
                assert!(!x.is_finite(), "block {block}");
            } else {
                assert_eq!(
                    bits(x),
                    bits(input_sample::<f32>(0, then + n as u64)),
                    "block {block}, frame {n}"
                );
            }
        }
    }
}

#[test]
fn neither_half_reports_idle_over_a_silent_input() {
    let mut rigs = Rigs::<f32>::new(ChannelMap::MONO, 64, 64);
    rigs.send.honour_idle(true);
    rigs.back.honour_idle(true);
    for n in 0..20u64 {
        let input = rigs.input;
        rigs.send.silence_audio_input(input);
        rigs.send
            .run(Samples::new(16), output_frame(n * 16))
            .unwrap();
        rigs.back
            .run(Samples::new(16), output_frame(n * 16))
            .unwrap();
        assert!(
            !rigs.send.has_reported_idle() && !rigs.send.is_skipped(),
            "send, block {n}"
        );
        assert!(
            !rigs.back.has_reported_idle() && !rigs.back.is_skipped(),
            "return, block {n}"
        );
    }
}

#[test]
fn a_pair_prepared_again_after_both_processors_are_dropped_holds_the_delay_bit_for_bit() {
    let (mut send, mut back) =
        feedback::<f64>(ChannelMap::MONO, Samples::new(128)).expect("a delay");
    for max_block in [16, 64, 128] {
        // Each pass is a restart with a larger largest block; the ring is the one of the first.
        let mut rigs = Rigs::from_halves(&mut send, &mut back, max_block);
        let heard = rigs.play(Order::ReturnFirst, max_block.min(17), TOTAL);
        assert_delayed(&heard, 128, &format!("restart with blocks of {max_block}"));
        assert_eq!(rigs.losses.get(), Samples::ZERO);
    }
}

#[test]
fn a_second_prepare_with_the_first_processor_alive_is_refused_by_name() {
    let (mut send, mut back) =
        feedback::<f32>(ChannelMap::MONO, Samples::new(64)).expect("a delay");
    let first = (
        prepare_alone(&mut send, &config(64)).unwrap(),
        prepare_alone(&mut back, &config(64)).unwrap(),
    );
    for refused in [
        prepare_alone(&mut send, &config(64)).err(),
        prepare_alone(&mut back, &config(64)).err(),
    ] {
        match refused.expect("refused") {
            PrepareError::Failed(cause) => {
                assert!(cause.downcast::<PreviousProcessorAlive>().is_ok());
            }
            other => panic!("prepare failed another way: {other}"),
        }
    }
    drop(first);
    assert!(prepare_alone(&mut send, &config(64)).is_ok());
    assert!(prepare_alone(&mut back, &config(64)).is_ok());
}

#[test]
fn a_restart_with_a_largest_block_over_the_delay_is_refused_by_name() {
    let (mut send, _back) = feedback::<f32>(ChannelMap::MONO, Samples::new(64)).expect("a delay");
    drop(prepare_alone(&mut send, &config(64)).unwrap());
    assert_eq!(
        refusal(prepare_alone(&mut send, &config(65)).err().unwrap()),
        DelayShorterThanBlock {
            delay: 64,
            max_block: 65
        }
    );
}
