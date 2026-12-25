//! Every change in what plays is joined: the frames after it are the old side, run on, fading,
//! and the new side taking what it leaves.

use crate::rig::*;
use tutti_buffers::ChannelMap;
use tutti_graph_node::RenderConfig;
use tutti_nodes_clip::{Clip, ClipAudio};
use tutti_timeline::{At, Command, Machine, SecondsPerSecond, Segment, TimeMap};
use tutti_units::{BeatDuration, Frame, Seconds};

const AT: usize = 1_000;

#[test]
fn a_stop_fades_the_frames_that_would_have_played() {
    let mut rig = Rig::mono(playing(0, 0.0), ramp_clip(0.0));
    rig.to(AT);
    rig.publish(stopped(0.0));
    rig.to(AT + 300);
    check(rig.mono_out(), 0..AT, |n| ramp(n, 0));
    check(rig.mono_out(), AT..AT + 300, |n| tail(ramp(n, 0), n - AT));
}

#[test]
fn a_start_in_the_middle_of_the_sample_fades_in() {
    let mut rig = Rig::mono(stopped(1.0), ramp_clip(0.0));
    rig.to(AT);
    rig.publish(playing(AT, 1.0));
    rig.to(AT + 200);
    check(rig.mono_out(), 0..AT, |_| 0.0);
    check(rig.mono_out(), AT..AT + 200, |n| {
        mix(0.0, ramp(BEAT + n - AT, 0), n - AT)
    });
}

/// A set crossfades the old value's frames into the new one's, and is applied once a block has
/// rendered from it.
#[test]
fn a_set_crossfades_and_is_applied() {
    let take = ramps(60_000, 1);
    let mut rig = Rig::mono(playing(0, 0.0), clip(ClipAudio::Float(take.clone()), 0.0));
    rig.to(AT);
    let negated = audio(60_000, 1, |n, c| -ramp(n, c) as f32);
    let set = rig
        .handle
        .set(clip(ClipAudio::Float(negated), 0.0))
        .unwrap();
    assert!(!rig.handle.applied().has_reached(set));
    rig.to(AT + 200);
    assert!(rig.handle.applied().has_reached(set));
    check(rig.mono_out(), AT..AT + 200, |n| {
        mix(ramp(n, 0), -ramp(n, 0), n - AT)
    });
}

/// A change that moves no frame composed ahead cuts nothing.
#[test]
fn a_set_that_moves_nothing_changes_nothing() {
    let take = ramps(60_000, 1);
    let value = clip(ClipAudio::Float(take), 0.0);
    let mut rig = Rig::mono(playing(0, 0.0), value.clone());
    rig.to(AT);
    rig.handle
        .set(value.with_length(BeatDuration::new(8.0)))
        .unwrap();
    rig.publish(playing(0, 0.0));
    rig.to(AT + 200);
    check(rig.mono_out(), 0..AT + 200, |n| ramp(n, 0));
}

#[test]
fn a_seek_crossfades_from_where_it_was() {
    let mut rig = Rig::mono(playing(0, 0.0), ramp_clip(0.0));
    rig.to(AT);
    rig.publish(playing(AT, 2.0));
    rig.to(AT + 200);
    check(rig.mono_out(), AT..AT + 200, |n| {
        mix(ramp(n, 0), ramp(2 * BEAT + n - AT, 0), n - AT)
    });
}

#[test]
fn a_loop_wrap_crossfades_on_its_frame() {
    // Beats 1 to 2 go round from frame 0 on.
    let mut rig = Rig::mono(looped(playing(0, 1.0), 1.0, 2.0), ramp_clip(0.0));
    rig.to(BEAT + 200);
    check(rig.mono_out(), 64..BEAT, |n| ramp(BEAT + n, 0));
    check(rig.mono_out(), BEAT..BEAT + 200, |n| {
        mix(ramp(BEAT + n, 0), ramp(n, 0), n - BEAT)
    });
}

/// A stop 32 frames before a wrap: what had been composed ahead, the wrap's fade included, is the
/// old side of the stop, and none of it sounds twice.
#[test]
fn a_change_over_a_fade_composed_ahead_takes_it_once() {
    let mut rig = Rig::mono(looped(playing(0, 1.0), 1.0, 2.0), ramp_clip(0.0));
    let at = BEAT - 32;
    rig.to(at);
    rig.publish(looped(stopped(1.0), 1.0, 2.0));
    rig.to(at + 200);
    let composed = |n: usize| {
        if n < BEAT {
            ramp(BEAT + n, 0)
        } else {
            mix(ramp(BEAT + n, 0), ramp(n, 0), n - BEAT)
        }
    };
    check(rig.mono_out(), at..at + 200, |n| tail(composed(n), n - at));
}

/// A window that ends 10 frames before a wrap: the wrap's old side includes the tail of the end,
/// which goes on under the clip's attack.
#[test]
fn an_end_and_a_wrap_ten_frames_apart_keep_both_tails() {
    let end = BEAT - 10;
    let length = BeatDuration::new(end as f64 / BEAT as f64);
    let value = ramp_clip(0.0).with_length(length);
    let mut rig = Rig::mono(looped(playing(0, 0.0), 0.0, 1.0), value);
    rig.to(BEAT + 200);
    check(rig.mono_out(), end..BEAT, |n| tail(ramp(n, 0), n - end));
    check(rig.mono_out(), BEAT..BEAT + 200, |n| {
        ramp(n - BEAT, 0) + tail(ramp(n, 0), n - end)
    });
}

/// A clip that exactly fills the loop: its end and the wrap on one frame are one jump, with one
/// tail under the attack.
#[test]
fn a_clip_filling_the_loop_has_one_jump_a_wrap() {
    let value = ramp_clip(0.0).with_length(BeatDuration::new(1.0));
    let mut rig = Rig::mono(looped(playing(0, 0.0), 0.0, 1.0), value);
    rig.to(2 * BEAT + 200);
    check(rig.mono_out(), 0..BEAT, |n| ramp(n, 0));
    for wrap in [BEAT, 2 * BEAT] {
        check(rig.mono_out(), wrap..wrap + 200, |n| {
            ramp(n - wrap, 0) + tail(ramp(BEAT + n - wrap, 0), n - wrap)
        });
    }
}

/// Play, a seek and a wrap onto the start of a ramp give its first value on their first frame,
/// where nothing was sounding before.
#[test]
fn a_start_on_the_first_frame_of_the_sample_keeps_the_attack() {
    // Play.
    let mut rig = Rig::mono(stopped(0.0), ramp_clip(0.0));
    rig.to(AT);
    rig.publish(playing(AT, 0.0));
    rig.to(AT + 100);
    check(rig.mono_out(), AT..AT + 100, |n| ramp(n - AT, 0));
    // A seek from before the clip.
    let mut rig = Rig::mono(playing(0, 0.0), ramp_clip(2.0));
    rig.to(AT);
    rig.publish(playing(AT, 2.0));
    rig.to(AT + 100);
    check(rig.mono_out(), AT..AT + 100, |n| ramp(n - AT, 0));
    // A wrap from past the clip's window: the loop is beats 2 to 4, the clip beats 2 to 3.
    let value = ramp_clip(2.0).with_length(BeatDuration::new(1.0));
    let mut rig = Rig::mono(looped(playing(0, 2.0), 2.0, 4.0), value);
    rig.to(2 * BEAT + 100);
    check(rig.mono_out(), 0..100, |n| ramp(n, 0));
    check(rig.mono_out(), 2 * BEAT..2 * BEAT + 100, |n| {
        ramp(n - 2 * BEAT, 0)
    });
}

/// A play queued for a frame lands on it: the machine's snapshot for that frame is published
/// before the block that starts there, and the frames composed ahead under the stopped one are
/// composed again before any is emitted.
#[test]
fn a_scheduled_start_is_exact() {
    let mut machine = Machine::new(stopped(0.0));
    let start = 1_024;
    let queued = machine
        .command(
            Command::Play {
                at: At::Frame(Frame::new(start as u64)),
            },
            Frame::ZERO,
        )
        .unwrap()
        .unwrap()
        .clone();
    let mut rig = Rig::mono(queued, ramp_clip(0.0));
    rig.to(start);
    rig.publish(machine.advance(Frame::new(start as u64)).unwrap().clone());
    rig.to(start + 100);
    check(rig.mono_out(), 0..start, |_| 0.0);
    check(rig.mono_out(), start..start + 100, |n| ramp(n - start, 0));
}

fn half_speed() -> TimeMap<Seconds> {
    TimeMap::new([Segment {
        start: Seconds::new(0.0),
        source: Seconds::new(0.0),
        slope: SecondsPerSecond::new(0.5).unwrap(),
    }])
    .unwrap()
}

/// A tempo edit from 120 to 121 BPM while a quarter-rate sine plays at half speed moves its
/// seconds map: the frames are those of the old place crossfading into the new one's. A move of
/// one output frame is half a source frame, and is spliced all the same.
#[test]
fn a_tempo_edit_before_the_playhead_moves_a_seconds_map_and_splices() {
    let sine = |n: usize| [0.0, 0.5, 0.0, -0.5][n % 4];
    let take = audio(60_000, 1, |n, _| sine(n) as f32);
    for at in [122, AT] {
        let value = clip(ClipAudio::Float(take.clone()), 0.0).with_map(half_speed());
        let mut rig = Rig::mono(playing(0, 0.0), value);
        // The frames read by a clip that never heard of the edit: the old side.
        let value = clip(ClipAudio::Float(take.clone()), 0.0).with_map(half_speed());
        let mut unmoved = Rig::mono(playing(0, 0.0), value);
        rig.to(at);
        // The beat reached at 120 BPM is `at / 24000`, which is `at * 120 / 121` frames at 121.
        let beat = at as f64 / BEAT as f64;
        rig.publish(transport(121.0, rolls(at, beat)));
        rig.to(at + 200);
        unmoved.to(at + 200);
        let place = (at as f64 * 120.0 / 121.0).floor() as usize;
        // The new side, read by a clip that started there.
        let value = clip(ClipAudio::Float(take.clone()), 0.0).with_map(half_speed());
        let from = place as f64 / BEAT as f64;
        let mut moved = Rig::mono(playing(0, from), value);
        moved.to(200);
        let (old, new) = (unmoved.mono_out(), moved.mono_out());
        assert_ne!(
            old[at..at + 200],
            new[64..][..136].to_vec()[..],
            "the edit moves nothing"
        );
        check(rig.mono_out(), at + 64..at + 200, |n| new[n - at]);
        check(rig.mono_out(), at..at + 64, |n| {
            mix(old[n], seek_new(&take, place + n - at), n - at)
        });
    }
}

/// The half-speed cubic read of a take at output frame `n` from the clip's start.
fn seek_new(take: &tutti_buffers::AudioBuf<f32>, n: usize) -> f64 {
    let at = |i: usize| f64::from(take.as_planes().plane(0)[i]);
    let i = n / 2;
    if n.is_multiple_of(2) {
        at(i)
    } else {
        // Catmull-Rom half way between two frames.
        (-at(i - 1) + 9.0 * at(i) + 9.0 * at(i + 1) - at(i + 2)) / 16.0
    }
}

/// Two clips that split one take at a beat sum to the take: the first runs on past its end as
/// the second fades in.
#[test]
fn two_clips_that_split_a_take_sum_to_it() {
    let take = ramps(60_000, 1);
    let split = 0.5;
    let first = clip(ClipAudio::Float(take.clone()), 0.0).with_length(BeatDuration::new(split));
    let rest = TimeMap::<Seconds>::new([Segment {
        start: Seconds::new(0.0),
        source: Seconds::new(0.25),
        slope: SecondsPerSecond::new(1.0).unwrap(),
    }])
    .unwrap();
    let second = clip(ClipAudio::Float(take), split).with_map(rest);
    let mut first = Rig::mono(playing(0, 0.0), first);
    let mut second = Rig::mono(playing(0, 0.0), second);
    first.to(BEAT);
    second.to(BEAT);
    let sum: Vec<f64> = first
        .mono_out()
        .iter()
        .zip(second.mono_out())
        .map(|(a, b)| a + b)
        .collect();
    check(&sum, 0..BEAT, |n| ramp(n, 0));
}

/// The last block of a removed node fades what it would have played, over as much of 64 frames
/// as the block has.
#[test]
fn a_removed_clip_fades_over_its_last_block() {
    for block in [512, 16] {
        let mut rig = Rig::mono(playing(0, 0.0), ramp_clip(0.0));
        rig.to(AT);
        let output = tutti_graph_node::OutputFrame::new(
            Frame::new(AT as u64),
            tutti_graph_node::Alignment::ZERO,
            tutti_graph_node::Arrival::ZERO,
        );
        rig.node
            .end(tutti_units::Samples::new(block), output)
            .unwrap();
        let out = rig.node.audio_output(rig.port);
        let faded = block.min(64);
        for (k, &sample) in out.plane(0).iter().enumerate() {
            let gain = faded.saturating_sub(k) as f64 / faded as f64;
            let want = gain * ramp(AT + k, 0);
            assert!(
                (f64::from(sample) - want).abs() < 2e-6,
                "frame {k} of {block}"
            );
        }
    }
}

/// A fork plays the value set when it was made, under its own transport.
#[test]
fn a_fork_does_not_follow_a_later_set() {
    let mut rig = Rig::mono(playing(0, 0.0), ramp_clip(0.0));
    let transport = tutti_nodes_clip::Publisher::new(playing(0, 1.0));
    let (mut node, handle): (Clip<f32>, _) = rig
        .handle
        .fork(&RenderConfig::default(), &transport)
        .unwrap();
    let mut fork = Rig::over(&mut node, handle, transport);
    let negated = audio(60_000, 1, |n, c| -ramp(n, c) as f32);
    rig.handle
        .set(clip(ClipAudio::Float(negated), 0.0))
        .unwrap();
    rig.to(200);
    fork.to(200);
    check(rig.mono_out(), 0..200, |n| -ramp(n, 0));
    check(fork.mono_out(), 64..200, |n| ramp(BEAT + n, 0));
    // A handle with no value forks a silent node.
    let (_, unset) = Clip::<f32>::new(&RenderConfig::default(), ChannelMap::MONO, &fork.transport);
    assert!(
        unset
            .fork(&RenderConfig::default(), &fork.transport)
            .is_ok()
    );
}
