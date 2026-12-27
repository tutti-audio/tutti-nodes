//! A response set while the node renders: the linear mix of the fade, the new response alone
//! after it, the newest of several, when it is applied, and the tail and idle across it.

use crate::support::{Rig, cut, direct, matrix, mono, noise, response, swap, taps};
use arc_lend::Collector;
use std::sync::Arc;
use std::thread;
use tutti_buffers::{Block, ChannelCount, ChannelMap, MaxBlock, Planes, PlanesMut};
use tutti_graph::{Graph, NodeKey};
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{
    Declaration, Io, Node, PrepareContext, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_contract::assert_near;
use tutti_nodes_convolution::{
    ConvolverControls, Head, ImpulseResponse, MatrixConvolver, ResponseHandle, ResponseRunner,
    ResponseSlot,
};
use tutti_nodes_idle::Idle;
use tutti_rt_lock::Mutex;
use tutti_units::{Frame, Samples, Tail};

const P: usize = 16;

/// What frame `n` of a fade of `fade` frames from `old` to `new`, started at frame `start`, holds.
fn crossfaded(old: f64, new: f64, start: usize, fade: usize, n: usize) -> f64 {
    if n < start {
        return old;
    }
    let gain = ((n - start + 1) as f64 / (fade + 1) as f64).min(1.0);
    old + gain * (new - old)
}

#[test]
fn a_fade_is_the_linear_mix_of_the_two_responses_and_ends_on_the_new_one() {
    const FADE: usize = 100;
    const AT: usize = 128;
    for head in [Head::Direct, Head::Latent] {
        let latency = if head == Head::Latent { P } else { 0 };
        let old = taps(70, &[(0, 1.0), (40, -0.5), (69, 0.25)]);
        let new = taps(90, &[(5, 0.5), (55, 0.5), (89, -0.25)]);
        let (mut node, handle) = mono(&old, cut(P, head), 90, FADE);
        let mut rig = Rig::new(&mut node);
        let mut out = rig.stream(AT / 64, 64, |_, n| noise(0, n));
        handle.set(response(&[&new], cut(P, head))).unwrap();
        out.extend(rig.stream(6, 64, |_, n| noise(0, n)));
        for (n, &y) in out.iter().enumerate() {
            let x = |k| noise(0, k);
            let want = crossfaded(
                direct(x, &old, latency, n),
                direct(x, &new, latency, n),
                AT,
                FADE,
                n,
            );
            assert_near(y, want, 1e-12, &format!("frame {n} of {head:?}"));
        }
    }
}

#[test]
fn a_matrix_fades_to_its_new_response_alike() {
    const FADE: usize = 40;
    let path = |gain| matrix(1, 2, &[&[gain], &[2.0 * gain]], cut(P, Head::Direct));
    let (mut node, ConvolverControls { response: handle }) = MatrixConvolver::new(
        ChannelMap::MONO,
        ChannelMap::STEREO,
        path(0.5),
        swap(0, FADE),
    )
    .unwrap();
    let mut rig = Rig::new(&mut node);
    rig.run(64, |_, _| 1.0);
    handle.set(path(0.25)).unwrap();
    let out = rig.run(64, |_, _| 1.0);
    for (c, scale) in [1.0, 2.0].into_iter().enumerate() {
        for (n, &y) in out[c].iter().enumerate() {
            let want = crossfaded(0.5 * scale, 0.25 * scale, 0, FADE, n);
            assert_near(y, want, 1e-12, "the matrix");
        }
    }
}

#[test]
fn the_newest_response_set_in_a_fade_is_played_after_it_and_the_ones_between_never() {
    let (mut node, handle) = mono(&[1.0], cut(P, Head::Direct), 16, 100);
    let mut rig = Rig::new(&mut node);
    rig.run(64, |_, _| 1.0);
    let delta = |gain: f64| response(&[&[gain]], cut(P, Head::Direct));
    handle.set(delta(0.5)).unwrap();
    rig.run(64, |_, _| 1.0);
    // The fade to 0.5 is under way, over frames 64 to 163.
    let replaced = handle.set(delta(100.0)).unwrap();
    let dropped = Arc::downgrade(&handle.current());
    let mut out = rig.run(32, |_, _| 1.0).swap_remove(0);
    let newest = handle
        .set(response(&[&[0.25, 0.0, 0.0]], cut(P, Head::Direct)))
        .unwrap();
    assert_eq!(handle.current().len().get(), 3, "the newest is the one set");
    assert!(dropped.upgrade().is_none(), "the replaced one is dropped");
    out.extend(rig.stream(4, 32, |_, _| 1.0));
    // The block at frame 192 is the first after the fade.
    for (n, &y) in out.iter().enumerate() {
        let frame = 128 + n;
        let want = if frame < 192 {
            crossfaded(1.0, 0.5, 64, 100, frame)
        } else {
            crossfaded(0.5, 0.25, 192, 100, frame)
        };
        assert_near(y, want, 1e-12, "the two fades");
    }
    assert!(!handle.running().generation.has_reached(replaced));
    rig.run(64, |_, _| 1.0);
    assert!(handle.running().generation.has_reached(newest));
}

#[test]
fn a_response_set_before_any_block_replaces_the_one_set_before_it() {
    let (mut node, handle) = mono(&[1.0], cut(P, Head::Direct), 0, 100);
    let mut rig = Rig::new(&mut node);
    rig.run(64, |_, _| 1.0);
    let delta = |gain: f64| response(&[&[gain]], cut(P, Head::Direct));
    for gain in [100.0, 200.0, 0.5] {
        handle.set(delta(gain)).unwrap();
    }
    for (n, &y) in rig.run(64, |_, _| 1.0)[0].iter().enumerate() {
        assert_near(y, crossfaded(1.0, 0.5, 0, 100, n), 1e-12, "one fade");
    }
}

#[test]
fn a_node_prepared_again_is_on_the_response_set_last() {
    let (mut node, handle) = mono(&[1.0], cut(P, Head::Direct), 0, 100);
    let mut rig = Rig::new(&mut node);
    rig.run(64, |_, _| 1.0);
    let delta = |gain: f64| response(&[&[gain]], cut(P, Head::Direct));
    handle.set(delta(0.5)).unwrap();
    rig.run(64, |_, _| 1.0);
    let waiting = handle.set(delta(0.25)).unwrap();
    drop(rig);
    let mut rig = Rig::new(&mut node);
    // Nothing has played it until a block is rendered.
    assert!(!handle.running().generation.has_reached(waiting));
    assert_near(rig.run(64, |_, _| 1.0)[0][0], 0.25, 0.0, "no fade");
    assert!(handle.running().generation.has_reached(waiting));
}

#[test]
fn a_set_is_applied_when_the_fade_has_ended() {
    let (mut node, handle) = mono(&[1.0], cut(P, Head::Direct), 0, 100);
    let start = handle.running().generation;
    let mut rig = Rig::new(&mut node);
    rig.run(64, |_, _| 1.0);
    let set = handle
        .set(response(&[&[0.5]], cut(P, Head::Direct)))
        .unwrap();
    assert!(!start.has_reached(set), "a set is a later generation");
    assert!(
        !handle.running().generation.has_reached(set),
        "no block has lent it"
    );
    rig.run(64, |_, _| 1.0);
    assert!(
        !handle.running().generation.has_reached(set),
        "36 frames of fade are left"
    );
    rig.run(64, |_, _| 1.0);
    assert!(handle.running().generation.has_reached(set));
}

#[test]
fn a_node_that_has_rung_out_takes_the_new_response_at_once() {
    let (mut node, handle) = mono(&[1.0], cut(P, Head::Direct), 0, 1_000);
    let mut rig = Rig::new(&mut node);
    rig.run(64, |_, _| 1.0);
    rig.run(64, |_, _| 0.0);
    rig.run(64, |_, _| 0.0);
    assert!(rig.is_skipped());
    let set = handle
        .set(response(&[&[0.5]], cut(P, Head::Direct)))
        .unwrap();
    // The set wakes it, over silence.
    rig.run(64, |_, _| 0.0);
    assert!(!rig.is_skipped());
    assert!(
        handle.running().generation.has_reached(set),
        "no fade over silence"
    );
    let out = rig.run(64, |_, _| 1.0).swap_remove(0);
    assert!(out.iter().all(|&y| y == 0.5), "{out:?}");
}

#[test]
fn a_node_that_has_had_no_sound_takes_the_new_response_at_once() {
    let (mut node, handle) = mono(&[1.0], cut(P, Head::Direct), 0, 1_000);
    let mut rig = Rig::new(&mut node);
    handle
        .set(response(&[&[0.5]], cut(P, Head::Direct)))
        .unwrap();
    let out = rig.run(64, |_, _| 1.0).swap_remove(0);
    assert!(out.iter().all(|&y| y == 0.5), "{out:?}");
}

#[test]
fn a_node_stays_awake_through_a_fade_and_applies_it() {
    // The delta has no tail at all, so only the fade keeps the node called over the silence.
    let (mut node, handle) = mono(&[1.0], cut(P, Head::Direct), 0, 500);
    let mut rig = Rig::new(&mut node);
    rig.run(64, |_, _| 1.0);
    let set = handle
        .set(response(&[&[0.5]], cut(P, Head::Direct)))
        .unwrap();
    rig.run(64, |_, _| 1.0);
    // The fade is 500 frames from frame 64: it ends in the seventh silent block.
    for block in 0..7 {
        rig.run(64, |_, _| 0.0);
        assert!(!rig.is_skipped(), "block {block}: skipped in the fade");
    }
    assert!(handle.running().generation.has_reached(set));
    rig.run(64, |_, _| 0.0);
    assert!(rig.is_skipped());
}

#[test]
fn a_longer_response_taken_before_the_node_has_rested_rings_out_to_its_own_tail() {
    let short = taps(31, &[(30, 0.5)]);
    let long = taps(301, &[(300, 0.5)]);
    let (mut node, handle) = mono(&short, cut(P, Head::Direct), 301, 8);
    let mut rig = Rig::new(&mut node);
    let impulse = |_, n: usize| f64::from(n == 0);
    let mut out = rig.stream(1, 16, impulse);
    handle
        .set(response(&[&long], cut(P, Head::Direct)))
        .unwrap();
    out.extend(rig.stream(25, 16, impulse));
    assert_near(
        out[300],
        0.5,
        1e-12,
        "the echo of the impulse through the longer response",
    );
    assert_near(
        out[30],
        0.5 * crossfaded(1.0, 0.0, 16, 8, 30),
        1e-12,
        "the fade is over by the echo",
    );
}

#[test]
fn a_shorter_fade_still_counts_the_longer_tail() {
    // The fade goes to a response with no tail: the node is called to the end of the old echo,
    // which sounds in the fade.
    let echo = taps(201, &[(200, 0.5)]);
    let (mut node, handle) = mono(&echo, cut(P, Head::Direct), 0, 400);
    let mut rig = Rig::new(&mut node);
    let impulse = |_, n: usize| f64::from(n == 0);
    let mut out = rig.stream(1, 16, impulse);
    handle
        .set(response(&[&[0.0]], cut(P, Head::Direct)))
        .unwrap();
    out.extend(rig.stream(30, 16, impulse));
    assert_near(
        out[200],
        0.5 * crossfaded(1.0, 0.0, 16, 400, 200),
        1e-12,
        "the old echo in the fade",
    );
}

#[test]
fn a_nan_in_a_fade_clears_the_node_and_leaves_the_new_response() {
    let (mut node, handle) = mono(&[1.0], cut(P, Head::Direct), 0, 1_000);
    let mut rig = Rig::new(&mut node);
    rig.run(64, |_, _| 1.0);
    let set = handle
        .set(response(&[&[0.5]], cut(P, Head::Direct)))
        .unwrap();
    rig.run(64, |_, n| if n == 70 { f64::NAN } else { 1.0 });
    assert!(handle.running().generation.has_reached(set));
    let out = rig.run(64, |_, _| 1.0).swap_remove(0);
    assert!(out.iter().all(|&y| y == 0.5), "{out:?}");
}

#[test]
fn a_node_has_one_processor_at_a_time_and_a_new_one_takes_the_last_response() {
    let (mut node, handle) = mono(&[1.0], cut(P, Head::Direct), 0, 0);
    let first = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    assert!(matches!(
        prepare_alone(&mut node, &RenderConfig::default()).map(|_| ()),
        Err(PrepareError::Failed(_))
    ));
    drop(first);
    let set = handle
        .set(response(&[&[0.5]], cut(P, Head::Direct)))
        .unwrap();
    let mut rig = Rig::new(&mut node);
    let out = rig.run(64, |_, _| 1.0).swap_remove(0);
    assert!(
        handle.running().generation.has_reached(set),
        "the new processor is made on it"
    );
    assert!(out.iter().all(|&y| y == 0.5), "{out:?}");
}

#[test]
fn a_response_taken_after_the_old_one_has_rung_out_hears_nothing_from_before() {
    // The delta has rung out within the block of the impulse, and no block has been silent yet, so
    // the node has not reported: the new response starts from silence all the same.
    let (mut node, handle) = mono(&[1.0], cut(P, Head::Direct), 101, 8);
    let mut rig = Rig::new(&mut node);
    let impulse = |_, n: usize| f64::from(n == 0);
    rig.run(64, impulse);
    let echo = taps(101, &[(100, 0.5)]);
    handle
        .set(response(&[&echo], cut(P, Head::Direct)))
        .unwrap();
    let out = rig.stream(2, 64, impulse);
    assert!(out.iter().all(|&y| y == 0.0), "{out:?}");
}

#[test]
fn the_tail_of_a_fade_is_the_longer_of_the_two_responses() {
    let delta_at = |at: usize| response(&[&taps(at + 1, &[(at, 1.0)])], cut(P, Head::Direct));
    let (mut slot, handle) =
        ResponseSlot::new(ChannelCount::MONO, delta_at(90), swap(91, 100)).unwrap();
    let mut runner = slot
        .prepare(&mut PrepareContext::new(
            &RenderConfig::default(),
            &mut Collector::new(),
        ))
        .unwrap();
    let mut tail_after = |handle_frames: usize| {
        runner.process_block(Frame::ZERO, Samples::ZERO, |lent| {
            let input = vec![1.0; handle_frames];
            let mut output = vec![0.0; handle_frames];
            let mut block = Block::new(Planes::mono(&input), PlanesMut::mono(&mut output)).unwrap();
            lent.process(&mut block).unwrap();
            lent.tail(Idle::FLOOR)
        })
    };
    assert_eq!(tail_after(64), Tail::Finite(Samples::new(90)));
    handle.set(delta_at(30)).unwrap();
    assert_eq!(tail_after(64), Tail::Finite(Samples::new(90)), "fading");
    assert_eq!(tail_after(64), Tail::Finite(Samples::new(30)), "faded");
}

#[test]
fn the_response_a_fade_went_from_is_dropped_once_it_is_seen_applied() {
    let (mut node, handle) = mono(&[1.0], cut(P, Head::Direct), 0, 100);
    let first = Arc::downgrade(&handle.current());
    let mut rig = Rig::new(&mut node);
    rig.run(64, |_, _| 1.0);
    let set = handle
        .set(response(&[&[0.5]], cut(P, Head::Direct)))
        .unwrap();
    rig.run(64, |_, _| 1.0);
    assert!(!handle.running().generation.has_reached(set));
    assert!(first.upgrade().is_some(), "the fade still reads it");
    rig.run(64, |_, _| 1.0);
    assert!(first.upgrade().is_some(), "the handle has not looked yet");
    assert!(handle.running().generation.has_reached(set));
    assert!(first.upgrade().is_none(), "nothing reads it any more");
    // What is left is the response in force: the node plays it, and takes the next.
    let out = rig.run(64, |_, _| 1.0);
    assert_near(out[0][63], 0.5, 1e-12, "the second response");
    let next = handle
        .set(response(&[&[0.25]], cut(P, Head::Direct)))
        .unwrap();
    let out = rig.stream(3, 64, |_, _| 1.0);
    assert_near(out[191], 0.25, 1e-12, "the third response");
    assert!(handle.running().generation.has_reached(next));
}

#[test]
fn clones_of_a_handle_replace_the_same_response() {
    let (mut node, handle) = mono(&[1.0], cut(P, Head::Direct), 0, 0);
    let mut rig = Rig::new(&mut node);
    rig.run(64, |_, _| 1.0);
    let one_tap = |gain: f64| response(&[&[gain]], cut(P, Head::Direct));
    let generations: Vec<_> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let handle = handle.clone();
                scope.spawn(move || {
                    (0..50)
                        .map(|_| handle.set(one_tap(0.5)).unwrap().get())
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        threads
            .into_iter()
            .flat_map(|thread| thread.join().unwrap())
            .collect()
    });
    let distinct: std::collections::BTreeSet<_> = generations.iter().collect();
    assert_eq!(
        distinct.len(),
        200,
        "each response has a generation of its own"
    );

    let newest = handle.clone().set(one_tap(0.25)).unwrap();
    assert!(Arc::ptr_eq(&handle.current(), &handle.clone().current()));
    let played = rig.run(64, |_, _| 1.0);
    assert_eq!(played[0].last(), Some(&0.25));
    let other = handle.clone();
    assert!(handle.running().generation.has_reached(newest));
    assert!(other.running().generation.has_reached(newest));
    assert!(generations.iter().all(|&set| set < newest.get()));
}

type Handle = Arc<Mutex<ResponseHandle<ImpulseResponse<f32>>>>;

/// A node over a [`ResponseSlot`] that asks its handle for [`ResponseHandle::applied`] while it
/// borrows the response, as an app on another thread may.
struct AsksDuringABlock {
    slot: ResponseSlot<ImpulseResponse<f32>>,
    handle: Handle,
}

struct Asking {
    runner: ResponseRunner<ImpulseResponse<f32>>,
    handle: Handle,
}

impl Node<f32> for AsksDuringABlock {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let processor = Asking {
            runner: self.slot.prepare(cx)?,
            handle: Arc::clone(&self.handle),
        };
        Ok((Declaration::new(), Box::new(processor)))
    }
}

impl Processor<f32> for Asking {
    fn process(&mut self, _io: &mut Io<'_, '_, f32>) {
        let handle = &self.handle;
        self.runner.process_block(Frame::ZERO, Samples::ZERO, |_| {
            // The call can wait for a lock, so it is made on another thread, as in an app.
            thread::scope(|scope| {
                scope
                    .spawn(|| handle.lock().running().generation)
                    .join()
                    .unwrap()
            });
        });
    }
}

#[test]
fn reclaim_frees_the_response_a_block_still_borrowed_when_it_was_dropped() {
    let h = |gain: f64| response::<f32>(&[&[gain]], cut(P, Head::Direct));
    let (slot, handle) = ResponseSlot::new(ChannelCount::MONO, h(1.0), swap(0, 0)).unwrap();
    let first = Arc::downgrade(&handle.current());
    let handle = Arc::new(Mutex::new(handle));
    let parts = Graph::<f32>::builder()
        .max_block(MaxBlock::new(Samples::new(64)).unwrap())
        .workers(0)
        .build()
        .unwrap();
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);
    let node = AsksDuringABlock {
        slot,
        handle: Arc::clone(&handle),
    };
    graph.add(NodeKey::new(1), node).unwrap();
    graph.commit().unwrap();
    let set = handle.lock().set(h(0.5)).unwrap();
    // The first block applies the response, the second sees it applied while it borrows the cell.
    renderer.render(Samples::new(64), |_, _, _| {});
    renderer.render(Samples::new(64), |_, _, _| {});
    assert!(handle.lock().running().generation.has_reached(set));
    assert!(first.upgrade().is_some(), "retired under the block's loan");
    graph.reclaim();
    assert!(first.upgrade().is_none());
}
