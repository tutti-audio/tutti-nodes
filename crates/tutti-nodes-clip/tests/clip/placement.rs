//! Where a frame reads: the start and end of the window, the maps, the layout and the formats.

use crate::rig::*;
use std::sync::Arc;
use tutti_buffers::{ChannelMap, I24};
use tutti_dsp_sample::{Direction, Loop, LoopMode, SampleLayout};
use tutti_nodes_clip::{ClipAudio, ClipValue};
use tutti_tempo::{TempoMap, TempoPoint, Transition};
use tutti_timeline::{SecondsPerBeat, SecondsPerSecond, Segment, TimeMap, Transport};
use tutti_units::{Beat, BeatDuration, Bpm, Samples, Seconds};

fn seconds_map(segments: &[(f64, f64, f64)]) -> TimeMap<Seconds> {
    TimeMap::new(segments.iter().map(|&(start, source, slope)| Segment {
        start: Seconds::new(start),
        source: Seconds::new(source),
        slope: SecondsPerSecond::new(slope).unwrap(),
    }))
    .unwrap()
}

fn beat_map(slope: f64) -> TimeMap<Beat> {
    TimeMap::new([Segment {
        start: BeatDuration::new(0.0),
        source: Seconds::new(0.0),
        slope: SecondsPerBeat::new(slope).unwrap(),
    }])
    .unwrap()
}

/// At 120 BPM and 48 kHz a clip at beat 1 starts on frame 24 000 and ends on its length's frame,
/// where its old side runs on past the window as it fades.
#[test]
fn a_clip_starts_on_its_frame_and_ends_on_its_lengths() {
    for block in [1, 7, 64, 500, 512] {
        let value = ramp_clip(1.0).with_length(BeatDuration::new(0.5));
        let mut rig = Rig::mono(playing(0, 0.0), value);
        let end = BEAT + BEAT / 2;
        while rig.frame() < end + 100 {
            rig.block(block);
        }
        let out = rig.mono_out();
        check(out, 0..BEAT, |_| 0.0);
        check(out, BEAT..end, |n| ramp(n - BEAT, 0));
        check(out, end..end + 100, |n| tail(ramp(n - BEAT, 0), n - end));
    }
}

/// At 130 BPM beat 1 falls between frames 22 153 and 22 154: the clip starts on the second and
/// reads its samples exactly, in every channel.
#[test]
fn a_start_between_frames_reads_the_samples_exactly() {
    let mut rig = Rig::<f32>::new(ChannelMap::STEREO, transport(130.0, rolls(0, 0.0)));
    rig.handle
        .set(clip(ClipAudio::Float(ramps(60_000, 2)), 1.0))
        .unwrap();
    rig.to(30_000);
    for (c, out) in rig.out.iter().enumerate() {
        assert_eq!(out[22_153], 0.0);
        let exact = out[22_154..]
            .iter()
            .enumerate()
            .all(|(n, &x)| x == ramp(n, c));
        assert!(exact, "channel {c}");
    }
    assert_eq!(rig.out.len(), 2);
}

#[test]
fn a_map_at_speed_s_reads_s_times_the_frame() {
    let value = ramp_clip(0.0).with_map(seconds_map(&[(0.0, 0.0, 1.5)]));
    let mut rig = Rig::mono(playing(0, 0.0), value);
    rig.to(4_000);
    // A cubic reads a straight line exactly, away from the file's ends.
    check(rig.mono_out(), 2..4_000, |n| {
        (1.5 * n as f64 + 1.0) / 65_536.0
    });
}

#[test]
fn a_warp_map_jumps_on_its_frame() {
    // The second segment starts 100 frames in and reads from source frame 30 000 on.
    let at = 100.0 / 48_000.0;
    let map = seconds_map(&[(0.0, 0.0, 1.0), (at, 30_000.0 / 48_000.0, 1.0)]);
    let mut rig = Rig::mono(playing(0, 0.0), ramp_clip(0.0).with_map(map));
    rig.to(300);
    check(rig.mono_out(), 0..100, |n| ramp(n, 0));
    check(rig.mono_out(), 100..300, |n| {
        mix(ramp(n, 0), ramp(30_000 + n - 100, 0), n - 100)
    });
}

/// At 60 BPM a beat lasts 48 000 frames: a beat map of 0.5 s a beat reads at half speed there,
/// and a clip with no map, or a seconds map, at its own speed.
#[test]
fn a_beat_map_follows_the_tempo_and_a_seconds_map_does_not() {
    let slow = || transport(60.0, rolls(0, 0.0));
    let mut followed = Rig::mono(slow(), ramp_clip(0.0).with_map(beat_map(0.5)));
    let mut fixed = Rig::mono(
        slow(),
        ramp_clip(0.0).with_map(seconds_map(&[(0.0, 0.0, 1.0)])),
    );
    let mut plain = Rig::mono(slow(), ramp_clip(0.0));
    for rig in [&mut followed, &mut fixed, &mut plain] {
        rig.to(2_000);
    }
    check(followed.mono_out(), 2..2_000, |n| {
        (n as f64 / 2.0 + 1.0) / 65_536.0
    });
    check(fixed.mono_out(), 0..2_000, |n| ramp(n, 0));
    check(plain.mono_out(), 0..2_000, |n| ramp(n, 0));
}

/// A region that ends inside the file fades past its end, and no audio past it fades ahead of
/// it.
#[test]
fn an_end_of_the_region_fades_as_an_end_of_the_clip_does() {
    let take = ramps(60_000, 1);
    let layout = SampleLayout::new(take.frames())
        .unwrap()
        .with_region(Samples::new(1_000)..Samples::new(2_000))
        .unwrap();
    let value = ClipValue::new(ClipAudio::Float(take), layout, Beat::new(0.0));
    let mut rig = Rig::mono(playing(0, 0.0), value);
    rig.to(1_200);
    // With no map the clip starts at the region's start.
    check(rig.mono_out(), 0..1_000, |n| {
        mix(0.0, ramp(1_000 + n, 0), n)
    });
    check(rig.mono_out(), 1_000..1_200, |n| {
        tail(ramp(1_000 + n, 0), n - 1_000)
    });
}

#[test]
fn a_reversed_and_a_looped_layout_read_as_the_sample_reader_does() {
    let take = ramps(1_000, 1);
    let reversed = SampleLayout::new(take.frames())
        .unwrap()
        .with_direction(Direction::Reverse)
        .unwrap();
    let value = ClipValue::new(
        ClipAudio::Float(Arc::clone(&take)),
        reversed,
        Beat::new(0.0),
    );
    let mut rig = Rig::mono(playing(0, 0.0), value);
    rig.to(1_000);
    check(rig.mono_out(), 0..1_000, |n| ramp(999 - n, 0));

    let looped = SampleLayout::new(take.frames())
        .unwrap()
        .with_loop(LoopMode::Continuous(
            Loop::new(Samples::new(200)..Samples::new(700)).unwrap(),
        ))
        .unwrap();
    let value = ClipValue::new(ClipAudio::Float(take), looped, Beat::new(0.0));
    let mut rig = Rig::mono(playing(0, 0.0), value);
    rig.to(3_000);
    check(rig.mono_out(), 0..3_000, |n| {
        ramp(if n < 700 { n } else { 200 + (n - 200) % 500 }, 0)
    });
}

/// An `f64` graph reads the same figures, and integer audio reads at full scale 1.
#[test]
fn both_widths_and_every_format_read_the_samples() {
    let wide = audio(4_000, 1, ramp);
    let mut rig = Rig::<f64>::mono(playing(0, 0.0), clip(ClipAudio::Float(wide), 0.0));
    rig.to(200);
    check(rig.mono_out(), 0..200, |n| ramp(n, 0));

    let short = audio(4_000, 1, |n, _| n as i16);
    let medium = audio(4_000, 1, |n, _| I24::new(n as i32 * 256).unwrap());
    let long = audio(4_000, 1, |n, _| (n as i32) * 65_536);
    let formats: [ClipAudio<f32>; 3] = [
        ClipAudio::I16(short),
        ClipAudio::I24(medium),
        ClipAudio::I32(long),
    ];
    for format in formats {
        let mut rig = Rig::mono(playing(0, 0.0), clip(format, 0.0));
        rig.to(200);
        check(rig.mono_out(), 0..200, |n| n as f64 / 32_768.0);
    }
}

/// A tempo that ramps from 60 to 240 BPM over the first beat, played from frame `since`.
fn ramping(since: usize) -> Transport {
    let point = |beat: f64, bpm: f64, transition| TempoPoint {
        beat: Beat::new(beat),
        tempo: Bpm::new(bpm).unwrap(),
        transition,
    };
    let tempo = TempoMap::new([
        point(0.0, 60.0, Transition::RampBeats { end: None }),
        point(1.0, 240.0, Transition::Step),
    ])
    .unwrap();
    Transport::new(tempo, Default::default(), RATE, Samples::new(512))
        .with_playback(rolls(since, 0.0))
        .unwrap()
}

/// A tempo ramp rendered in other blocks gives the same bits: in a ramp a beat is on a line
/// between two places, which must not move with the block.
#[test]
fn no_output_frame_depends_on_where_blocks_are_cut() {
    let render = |blocks: &[usize]| {
        let value = ramp_clip(0.0).with_map(beat_map(0.3));
        let mut rig = Rig::mono(ramping(0), value);
        let mut sizes = blocks.iter().copied().cycle();
        while rig.frame() < 9_000 {
            let size = sizes.next().unwrap().min(9_000 - rig.frame());
            rig.block(size);
        }
        rig.mono_out().to_vec()
    };
    let whole = render(&[500]);
    for blocks in [&[1][..], &[7, 64, 13], &[512, 3]] {
        let cut = render(blocks);
        let differs = whole.iter().zip(&cut).position(|(a, b)| a != b);
        assert_eq!(differs, None, "blocks of {blocks:?}");
    }
    assert!(whole[8_000] > 0.0);
}

/// How long the transport stood stopped before a play changes nothing from the roll frame on,
/// in a tempo ramp too, whose frames are cut in a grid from that frame.
#[test]
fn the_output_does_not_depend_on_how_long_the_transport_was_stopped() {
    let render = |stopped_blocks: usize| {
        let value = ramp_clip(0.0).with_map(beat_map(0.3));
        let mut rig = Rig::mono(stopped(0.0), value);
        for _ in 0..stopped_blocks {
            rig.block(17);
        }
        let roll = rig.frame();
        rig.publish(ramping(roll));
        rig.to(roll + 3_000);
        rig.mono_out()[roll..].to_vec()
    };
    let (once, long) = (render(1), render(100));
    assert!(once[2_000] > 0.0);
    assert_eq!(once.iter().zip(&long).position(|(a, b)| a != b), None);
}
