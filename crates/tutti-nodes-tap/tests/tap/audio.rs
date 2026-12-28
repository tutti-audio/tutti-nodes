//! The audio tap.

use crate::support::{STEREO, audio_input, fill, rig, run, sample};
use tutti_buffers::{ChannelCount, Float, PlanesBuf};
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_tap::{AudioTap, AudioTapReader, MARKS, Pull, Span};
use tutti_units::{Frame, Samples};

/// Every span the reader has now, read into a buffer of `room` frames, with the samples each
/// span carried.
fn drain<F: Float>(reader: &mut AudioTapReader<F>, room: usize) -> Vec<(Span, Vec<Vec<f64>>)> {
    let mut buffer = PlanesBuf::<F>::zero(reader.channels(), Samples::new(room));
    let mut spans = Vec::new();
    while let Pull::Ready(span) = reader.pull(buffer.as_planes_mut()) {
        let planes = buffer.as_planes();
        let carried = (0..reader.channels().count())
            .map(|c| {
                planes.plane(c)[..span.frames.get()]
                    .iter()
                    .map(|&x| x.into())
                    .collect()
            })
            .collect();
        spans.push((span, carried));
    }
    spans
}

/// The frames of `spans` as `(output frame, channel 0, channel 1)`.
fn frames_of(spans: &[(Span, Vec<Vec<f64>>)]) -> Vec<(u64, f64, f64)> {
    spans
        .iter()
        .flat_map(|(span, planes)| {
            (0..span.frames.get())
                .map(move |i| (span.start.get() + i as u64, planes[0][i], planes[1][i]))
        })
        .collect()
}

fn frames_written_equal_frames_read<F: Float>() {
    for block in [1usize, 3, 16, 17, 31, 64] {
        let (mut tap, mut reader) = AudioTap::<F>::new(STEREO, Samples::new(512));
        let mut rig = rig(&mut tap);
        let port = audio_input(&rig);
        let mut seen = Vec::new();
        let mut start = 0u64;
        while start < 1000 {
            fill(&mut rig, port, block, start);
            run(&mut rig, block, start);
            start += block as u64;
            seen.extend(drain(&mut reader, 40));
        }
        let frames = frames_of(&seen);
        assert_eq!(
            frames.len() as u64,
            start,
            "block {block}: every frame arrives"
        );
        for (index, (frame, left, right)) in frames.into_iter().enumerate() {
            assert_eq!(
                frame, index as u64,
                "block {block}: the stamp of frame {index}"
            );
            let (l, r): (f64, f64) = (sample::<F>(0, frame).into(), sample::<F>(1, frame).into());
            assert_eq!(
                left.to_bits(),
                l.to_bits(),
                "block {block}: left at {frame}"
            );
            assert_eq!(
                right.to_bits(),
                r.to_bits(),
                "block {block}: right at {frame}"
            );
        }
        assert!(
            seen.iter().all(|(span, _)| span.gap == Samples::ZERO),
            "block {block}: no gap"
        );
        assert_eq!(
            reader.losses(),
            Samples::ZERO,
            "block {block}: nothing lost"
        );
    }
}

#[test]
fn the_frames_read_are_the_frames_written_bit_for_bit_with_their_stamps_f32() {
    frames_written_equal_frames_read::<f32>();
}

#[test]
fn the_frames_read_are_the_frames_written_bit_for_bit_with_their_stamps_f64() {
    frames_written_equal_frames_read::<f64>();
}

#[test]
fn a_full_ring_loses_exactly_the_newest_frames_and_counts_them() {
    let (mut tap, mut reader) = AudioTap::<f32>::new(STEREO, Samples::new(10));
    let mut rig = rig(&mut tap);
    let port = audio_input(&rig);
    // A block of 16 against room for 10: frames 0..10 come in, frames 10..16 are lost.
    fill(&mut rig, port, 16, 0);
    run(&mut rig, 16, 0);
    assert_eq!(reader.losses(), Samples::new(6));
    assert_eq!(reader.available(), Samples::new(10));
    let frames = frames_of(&drain(&mut reader, 16));
    let stamps: Vec<u64> = frames.iter().map(|f| f.0).collect();
    assert_eq!(stamps, (0..10).collect::<Vec<_>>());
    for (frame, left, _) in frames {
        assert_eq!(left, f64::from(sample::<f32>(0, frame)));
    }
}

#[test]
fn a_block_into_a_full_ring_is_lost_whole_and_counted() {
    let (mut tap, mut reader) = AudioTap::<f32>::new(STEREO, Samples::new(8));
    let mut rig = rig(&mut tap);
    let port = audio_input(&rig);
    fill(&mut rig, port, 8, 0);
    run(&mut rig, 8, 0);
    fill(&mut rig, port, 5, 8);
    run(&mut rig, 5, 8);
    assert_eq!(reader.losses(), Samples::new(5));
    assert_eq!(frames_of(&drain(&mut reader, 16)).len(), 8);
}

#[test]
fn a_gap_appears_exactly_where_frames_were_lost() {
    let (mut tap, mut reader) = AudioTap::<f32>::new(STEREO, Samples::new(10));
    let mut rig = rig(&mut tap);
    let port = audio_input(&rig);
    let mut spans = Vec::new();
    let mut block = |rig: &mut _, start: u64, frames: usize, drained: bool| {
        fill(rig, port, frames, start);
        run(rig, frames, start);
        if drained {
            spans.extend(drain(&mut reader, 16).into_iter().map(|(span, _)| span));
        }
        reader.losses().get() as u64
    };
    // 0..10 fit and 10..16 are lost.
    assert_eq!(block(&mut rig, 0, 16, true), 6);
    // 16..20 fit after the drain, with the 6 lost frames before them.
    assert_eq!(block(&mut rig, 16, 4, true), 6);
    // 20..30 fill the ring and 30..34 find it full, so all four are lost.
    assert_eq!(block(&mut rig, 20, 10, false), 6);
    assert_eq!(block(&mut rig, 30, 4, true), 10);
    // 34..38 fit and follow the 4 lost frames.
    assert_eq!(block(&mut rig, 34, 4, true), 10);
    let span = |start, frames, lost| Span {
        start: Frame::new(start),
        frames: Samples::new(frames),
        gap: Samples::new(lost),
        lost: Samples::new(lost),
    };
    assert_eq!(
        spans,
        [
            span(0, 10, 0),
            span(16, 4, 6),
            span(20, 10, 0),
            span(34, 4, 4)
        ]
    );
}

#[test]
fn a_jump_of_the_output_frame_starts_a_span_and_a_jump_forward_is_a_gap() {
    let (mut tap, mut reader) = AudioTap::<f32>::new(STEREO, Samples::new(64));
    let mut rig = rig(&mut tap);
    let port = audio_input(&rig);
    let mut spans = Vec::new();
    for (start, frames) in [(0u64, 8usize), (8, 8), (100, 8), (40, 8)] {
        fill(&mut rig, port, frames, start);
        run(&mut rig, frames, start);
        spans.extend(drain(&mut reader, 64).into_iter().map(|(span, _)| span));
    }
    let span = |start, frames, gap| Span {
        start: Frame::new(start),
        frames: Samples::new(frames),
        gap: Samples::new(gap),
        lost: Samples::ZERO,
    };
    // A jump back to frame 40 is a new span that no frames lie before.
    assert_eq!(
        spans,
        [
            span(0, 8, 0),
            span(8, 8, 0),
            span(100, 8, 84),
            span(40, 8, 0)
        ]
    );
    assert_eq!(reader.losses(), Samples::ZERO);
}

#[test]
fn a_read_into_a_short_buffer_takes_the_span_in_pieces_without_a_gap() {
    let (mut tap, mut reader) = AudioTap::<f32>::new(STEREO, Samples::new(64));
    let mut rig = rig(&mut tap);
    let port = audio_input(&rig);
    fill(&mut rig, port, 10, 500);
    run(&mut rig, 10, 500);
    let spans = drain(&mut reader, 3);
    let starts: Vec<(u64, usize, usize)> = spans
        .iter()
        .map(|(span, _)| (span.start.get(), span.frames.get(), span.gap.get()))
        .collect();
    assert_eq!(starts, [(500, 3, 0), (503, 3, 0), (506, 3, 0), (509, 1, 0)]);
    let left: Vec<f64> = frames_of(&spans).into_iter().map(|f| f.1).collect();
    let expected: Vec<f64> = (500..510).map(|f| f64::from(sample::<f32>(0, f))).collect();
    assert_eq!(left, expected);
}

#[test]
fn a_span_the_mark_ring_cannot_note_is_lost_whole_and_counted() {
    let (mut tap, mut reader) = AudioTap::<f32>::new(STEREO, Samples::new(4096));
    let mut rig = rig(&mut tap);
    let port = audio_input(&rig);
    // Every block starts two frames after the one before ends: each is a span of its own.
    for index in 0..=MARKS as u64 {
        fill(&mut rig, port, 1, index * 2);
        run(&mut rig, 1, index * 2);
    }
    assert_eq!(reader.losses(), Samples::new(1));
    let spans = drain(&mut reader, 4);
    assert_eq!(spans.len(), MARKS);
    assert!(
        spans
            .iter()
            .skip(1)
            .all(|(span, _)| span.gap == Samples::new(1) && span.lost == Samples::ZERO)
    );
    // The next span that is noted says that one frame was lost, though two more were skipped.
    fill(&mut rig, port, 1, 200);
    run(&mut rig, 1, 200);
    let next = drain(&mut reader, 4)[0].0;
    let gap = 200 - (2 * MARKS as u64 - 1);
    assert_eq!((next.gap.get() as u64, next.lost), (gap, Samples::new(1)));
}

#[test]
fn a_span_counts_the_lost_frames_apart_from_a_jump() {
    // 0..10 fit and 10..16 are lost. Then the output frame goes on, or jumps.
    for (start, gap) in [(16u64, 6), (116, 106), (12, 2), (10, 0), (4, 0)] {
        let (mut tap, mut reader) = AudioTap::<f32>::new(STEREO, Samples::new(10));
        let mut rig = rig(&mut tap);
        let port = audio_input(&rig);
        fill(&mut rig, port, 16, 0);
        run(&mut rig, 16, 0);
        assert_eq!(drain(&mut reader, 16)[0].0.lost, Samples::ZERO);
        fill(&mut rig, port, 4, start);
        run(&mut rig, 4, start);
        let spans = drain(&mut reader, 3);
        let counts: Vec<_> = spans
            .iter()
            .map(|(span, _)| (span.gap.get(), span.lost.get()))
            .collect();
        // Only the first piece of the span counts them.
        assert_eq!(counts, [(gap, 6), (0, 0)], "from frame {start}");
        assert_eq!(spans[0].0.start, Frame::new(start));
    }
}

#[test]
fn a_loss_is_with_the_span_after_it_when_several_are_waiting() {
    let (mut tap, mut reader) = AudioTap::<f32>::new(STEREO, Samples::new(10));
    let mut rig = rig(&mut tap);
    let port = audio_input(&rig);
    let mut block = |start, frames| {
        fill(&mut rig, port, frames, start);
        run(&mut rig, frames, start);
    };
    // 0..10 fit, 10..17 are lost, and 17..20 fit into the room that one read makes.
    block(0, 8);
    block(8, 5);
    block(13, 4);
    let mut buffer = PlanesBuf::<f32>::zero(reader.channels(), Samples::new(4));
    let first = reader.pull(buffer.as_planes_mut()).ready().unwrap();
    block(17, 3);
    // A read into no frames takes nothing, the count neither.
    let mut empty = PlanesBuf::<f32>::zero(reader.channels(), Samples::ZERO);
    let mut spans = vec![first];
    for _ in 0..3 {
        assert_eq!(reader.pull(empty.as_planes_mut()), Pull::Starved);
        spans.push(reader.pull(buffer.as_planes_mut()).ready().unwrap());
    }
    let counts: Vec<_> = spans
        .iter()
        .map(|span| (span.start.get(), span.frames.get(), span.lost.get()))
        .collect();
    assert_eq!(counts, [(0, 4, 0), (4, 4, 0), (8, 2, 0), (17, 3, 7)]);
}

#[test]
fn a_tap_prepared_again_goes_on_counting_what_is_lost() {
    let (mut tap, mut reader) = AudioTap::<f32>::new(STEREO, Samples::new(10));
    let mut spans = Vec::new();
    for start in [0, 100, 200] {
        let mut rig = rig(&mut tap);
        let port = audio_input(&rig);
        fill(&mut rig, port, 16, start);
        run(&mut rig, 16, start);
        spans.extend(drain(&mut reader, 16).into_iter().map(|(span, _)| span));
    }
    let lost: Vec<_> = spans.iter().map(|span| span.lost.get()).collect();
    assert_eq!(lost, [0, 6, 6]);
}

#[test]
fn the_lost_frames_of_the_spans_add_up_to_the_losses() {
    let (mut tap, mut reader) = AudioTap::<f32>::new(STEREO, Samples::new(10));
    let mut rig = rig(&mut tap);
    let port = audio_input(&rig);
    let (mut start, mut lost) = (0u64, 0);
    for index in 0..200u64 {
        let frames = 1 + (index * 7 % 13) as usize;
        fill(&mut rig, port, frames, start);
        run(&mut rig, frames, start);
        // Now and then a jump, ahead or back.
        start = match index % 11 {
            3 => start + 40,
            7 => start.saturating_sub(5),
            _ => start + frames as u64,
        };
        if index % 3 == 0 {
            let before = reader.losses().get() as u64;
            let spans = drain(&mut reader, 16);
            lost += spans
                .iter()
                .map(|(span, _)| span.lost.get() as u64)
                .sum::<u64>();
            assert!(lost <= before);
        }
    }
    // An empty queue and one more frame: all losses are before that.
    drain(&mut reader, 16)
        .iter()
        .for_each(|(span, _)| lost += span.lost.get() as u64);
    fill(&mut rig, port, 1, start);
    run(&mut rig, 1, start);
    lost += drain(&mut reader, 16)[0].0.lost.get() as u64;
    assert!(lost > 0);
    assert_eq!(lost, reader.losses().get() as u64);
}

#[test]
fn a_read_answers_starved_until_the_tap_is_gone_and_ended_after() {
    let (mut tap, mut reader) = AudioTap::<f32>::new(STEREO, Samples::new(16));
    let mut rig = rig(&mut tap);
    let port = audio_input(&rig);
    let mut buffer = PlanesBuf::<f32>::zero(ChannelCount::STEREO, Samples::new(8));
    assert_eq!(reader.pull(buffer.as_planes_mut()), Pull::Starved);
    fill(&mut rig, port, 4, 0);
    run(&mut rig, 4, 0);
    drop(rig);
    drop(tap);
    let first = reader.pull(buffer.as_planes_mut()).ready().unwrap();
    assert_eq!(first.frames, Samples::new(4));
    assert_eq!(reader.pull(buffer.as_planes_mut()), Pull::Ended);
}

#[test]
fn a_tap_prepared_again_while_its_processor_is_alive_is_refused_by_name() {
    let (mut tap, _reader) = AudioTap::<f32>::new(STEREO, Samples::new(16));
    let config = crate::support::config();
    let first = prepare_alone(&mut tap, &config).expect("the first prepare");
    let refused = prepare_alone(&mut tap, &config)
        .err()
        .expect("the second prepare is refused");
    assert!(
        refused.to_string().contains("one processor at a time"),
        "{refused}"
    );
    drop(first);
    assert!(
        prepare_alone(&mut tap, &config).is_ok(),
        "the processor dropped"
    );
}

#[test]
fn a_tap_prepared_again_after_its_processor_dropped_goes_on_with_a_new_span() {
    let (mut tap, mut reader) = AudioTap::<f32>::new(STEREO, Samples::new(64));
    let mut first = rig(&mut tap);
    let port = audio_input(&first);
    fill(&mut first, port, 8, 0);
    run(&mut first, 8, 0);
    drop(first);
    // The second processor starts at frame 100, and the ring still holds the first's frames.
    let mut second = rig(&mut tap);
    fill(&mut second, port, 8, 100);
    run(&mut second, 8, 100);
    // The third processor starts where the second ended: a new span all the same, with no gap.
    drop(second);
    let mut third = rig(&mut tap);
    fill(&mut third, port, 8, 108);
    run(&mut third, 8, 108);
    let span = |start, gap| Span {
        start: Frame::new(start),
        frames: Samples::new(8),
        gap: Samples::new(gap),
        lost: Samples::ZERO,
    };
    let spans: Vec<Span> = drain(&mut reader, 16)
        .into_iter()
        .map(|(span, _)| span)
        .collect();
    assert_eq!(spans, [span(0, 0), span(100, 92), span(108, 0)]);
    assert_eq!(reader.losses(), Samples::ZERO);
}

#[test]
fn the_contract_finds_no_allocation_in_process_with_a_ring_that_fills() {
    use tutti_nodes_contract::{Instance, Shape, process_does_not_allocate};
    let shape = Shape {
        signals: 1,
        controls: 0,
    };
    // A ring of 40 frames against scripts of thousands: it fills and refuses most of them.
    process_does_not_allocate::<f32>(
        || Instance::new(AudioTap::<f32>::new(STEREO, Samples::new(40)).0),
        shape,
        crate::support::config(),
    );
}

#[test]
fn a_tap_never_reports_idle_so_silence_is_recorded_at_its_frames() {
    let (mut tap, mut reader) = AudioTap::<f32>::new(STEREO, Samples::new(64));
    let mut rig = rig(&mut tap);
    rig.honour_idle(true);
    let port = audio_input(&rig);
    for block in 0..5u64 {
        fill(&mut rig, port, 8, block * 8);
        rig.audio_input_mut(port).silence();
        rig.silence_audio_input(port);
        run(&mut rig, 8, block * 8);
        assert!(!rig.is_skipped(), "block {block} is called");
    }
    let spans = drain(&mut reader, 64);
    assert_eq!(frames_of(&spans).len(), 40);
    assert!(frames_of(&spans).iter().all(|f| f.1 == 0.0 && f.2 == 0.0));
}

/// The left channel of the recording from `*next` on, read with `read_from` into a buffer of `room`
/// frames until there is no more, and how many of its frames were silence, the tap having no sound for them.
fn follow(reader: &mut AudioTapReader<f32>, next: &mut Frame, room: usize) -> (Vec<f32>, usize) {
    let mut buffer = PlanesBuf::<f32>::zero(reader.channels(), Samples::new(room));
    let (mut left, mut lost) = (Vec::new(), 0);
    loop {
        // What is left from a call before must not pass for sound.
        for channel in 0..2 {
            buffer.as_planes_mut().plane_mut(channel).fill(-1.0);
        }
        let Pull::Ready(filled) = reader.read_from(*next, buffer.as_planes_mut()) else {
            return (left, lost);
        };
        left.extend_from_slice(&buffer.as_planes().plane(0)[..filled.frames.get()]);
        lost += filled.lost.get();
        *next += filled.frames;
    }
}

/// The left channel of output frames `frames`, silent in `silent`.
fn expected(frames: std::ops::Range<u64>, silent: &[(u64, u64)]) -> Vec<f32> {
    frames
        .map(|frame| {
            let is_silent = silent.iter().any(|&(from, to)| (from..to).contains(&frame));
            if is_silent { 0.0 } else { sample(0, frame) }
        })
        .collect()
}

#[test]
fn read_from_puts_silence_where_frames_were_lost_so_the_rest_stays_in_its_place() {
    let (mut tap, mut reader) = AudioTap::<f32>::new(STEREO, Samples::new(10));
    let mut rig = rig(&mut tap);
    let port = audio_input(&rig);
    let mut next = Frame::ZERO;
    // 0..10 fit and 10..16 are lost, with nothing after them yet.
    fill(&mut rig, port, 16, 0);
    run(&mut rig, 16, 0);
    assert_eq!(
        follow(&mut reader, &mut next, 3),
        (expected(0..16, &[(10, 16)]), 6)
    );
    // Lost whole blocks after that: known without a span after them.
    fill(&mut rig, port, 10, 16);
    run(&mut rig, 10, 16);
    fill(&mut rig, port, 4, 26);
    run(&mut rig, 4, 26);
    assert_eq!(
        follow(&mut reader, &mut next, 64),
        (expected(16..30, &[(26, 30)]), 4)
    );
    // And the sound after the hole lands where it belongs, counted once.
    fill(&mut rig, port, 8, 30);
    run(&mut rig, 8, 30);
    assert_eq!(
        follow(&mut reader, &mut next, 64),
        (expected(30..38, &[]), 0)
    );
    assert_eq!(reader.losses(), Samples::new(10));
}

#[test]
fn read_from_fills_a_jump_forward_with_silence_and_drops_what_a_jump_back_repeats() {
    let (mut tap, mut reader) = AudioTap::<f32>::new(STEREO, Samples::new(64));
    let mut rig = rig(&mut tap);
    let port = audio_input(&rig);
    for (start, frames) in [(4u64, 4usize), (12, 4), (14, 6)] {
        fill(&mut rig, port, frames, start);
        run(&mut rig, frames, start);
    }
    // Nothing was recorded for 0..4 and 8..12, and 14..16 came twice.
    let mut next = Frame::ZERO;
    assert_eq!(
        follow(&mut reader, &mut next, 64),
        (expected(0..20, &[(0, 4), (8, 12)]), 8)
    );
}

#[test]
fn read_from_drops_what_is_before_the_frame_it_is_asked_for_and_ends_with_the_tap() {
    let (mut tap, mut reader) = AudioTap::<f32>::new(STEREO, Samples::new(64));
    let mut rig = rig(&mut tap);
    let port = audio_input(&rig);
    let mut buffer = PlanesBuf::<f32>::zero(ChannelCount::STEREO, Samples::new(8));
    assert_eq!(reader.first_frame(), None);
    assert_eq!(
        reader.read_from(Frame::ZERO, buffer.as_planes_mut()),
        Pull::Starved
    );
    fill(&mut rig, port, 16, 100);
    run(&mut rig, 16, 100);
    assert_eq!(reader.first_frame(), Some(Frame::new(100)));
    let mut next = Frame::new(106);
    assert_eq!(
        follow(&mut reader, &mut next, 64),
        (expected(106..116, &[]), 0)
    );
    assert_eq!(reader.first_frame(), None);
    assert!(!reader.is_closed());
    fill(&mut rig, port, 4, 116);
    run(&mut rig, 4, 116);
    drop(rig);
    drop(tap);
    assert!(reader.is_closed());
    // Asking for a frame past all of it drops the rest.
    assert_eq!(
        reader.read_from(Frame::new(200), buffer.as_planes_mut()),
        Pull::Ended
    );
    assert_eq!(reader.available(), Samples::ZERO);
}

#[test]
fn discard_before_drops_up_to_the_frame_and_counts_nothing_lost() {
    let (mut tap, mut reader) = AudioTap::<f32>::new(STEREO, Samples::new(64));
    let mut rig = rig(&mut tap);
    let port = audio_input(&rig);
    reader.discard_before(Frame::new(10));
    // Two blocks with a jump between them.
    for (start, frames) in [(100u64, 8usize), (120, 8)] {
        fill(&mut rig, port, frames, start);
        run(&mut rig, frames, start);
    }
    reader.discard_before(Frame::new(100));
    assert_eq!(reader.available(), Samples::new(16));
    // Across the first block and into the second.
    reader.discard_before(Frame::new(123));
    assert_eq!(reader.first_frame(), Some(Frame::new(123)));
    assert_eq!(reader.available(), Samples::new(5));
    let mut buffer = PlanesBuf::<f32>::zero(ChannelCount::STEREO, Samples::new(8));
    let Pull::Ready(span) = reader.pull(buffer.as_planes_mut()) else {
        panic!("five frames are left");
    };
    assert_eq!(
        (span.start, span.frames),
        (Frame::new(123), Samples::new(5))
    );
    assert_eq!((span.gap, span.lost), (Samples::ZERO, Samples::ZERO));
    assert_eq!(buffer.as_planes().plane(0)[..5], expected(123..128, &[]));
    assert_eq!(reader.losses(), Samples::ZERO);
}

/// What is dropped makes room, so a queue that is read in no other way does not fill.
#[test]
fn discard_before_makes_room_in_the_queue() {
    let (mut tap, mut reader) = AudioTap::<f32>::new(STEREO, Samples::new(8));
    let mut rig = rig(&mut tap);
    let port = audio_input(&rig);
    for block in 0..4u64 {
        fill(&mut rig, port, 8, block * 8);
        run(&mut rig, 8, block * 8);
        reader.discard_before(Frame::new(block * 8 + 8));
    }
    assert_eq!(reader.available(), Samples::ZERO);
    assert_eq!(reader.losses(), Samples::ZERO);
}

/// A latency drop during an overrun: the output frame goes back while the queue is full. The frames
/// lost twice over are silent once, and what is recorded after them is heard.
#[test]
fn read_from_is_right_when_the_output_frame_goes_back_while_frames_are_lost() {
    let (mut tap, mut reader) = AudioTap::<f32>::new(STEREO, Samples::new(2));
    let mut rig = rig(&mut tap);
    let port = audio_input(&rig);
    // 100..102 fit, 102..111 are lost, then 103..109 are lost again.
    for (start, frames) in [(100u64, 11usize), (103, 6)] {
        fill(&mut rig, port, frames, start);
        run(&mut rig, frames, start);
    }
    let mut next = Frame::new(100);
    assert_eq!(
        follow(&mut reader, &mut next, 64),
        (expected(100..109, &[(102, 109)]), 7)
    );
    fill(&mut rig, port, 2, 109);
    run(&mut rig, 2, 109);
    assert_eq!(
        follow(&mut reader, &mut next, 64),
        (expected(109..111, &[]), 0)
    );
}
