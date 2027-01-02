//! A clip that keeps its pitch renders the same frames however many a call asks for, where its
//! vocoder takes over from the source read at unit step too. At 120 BPM a beat is 24 000 frames.

use crate::clip_test_setup::*;
use crate::drive::{Built, ClipHandle, ClipValue, memory_clip};
use arc_lend::Publisher;
use tutti_buffers::ChannelMap;
use tutti_dsp_sample::SampleLayout;
use tutti_nodes_clip::{ClipAudio, VocoderSettings};
use tutti_tempo::TempoMap;
use tutti_timeline::{At, Command, SecondsPerSecond, Segment, TimeMap};
use tutti_units::{Beat, Bpm, Frame, Samples, Seconds};

const FRAMES: usize = 200_000;

type Setup = ClipTestSetup<f32, ClipHandle>;

/// A tone under noise, played at `speed` with its pitch kept.
fn stretched(speed: f64) -> Setup {
    let take = audio(FRAMES, 1, |n, _| {
        let mixed = (n as u32 ^ 0x5851_f42d).wrapping_mul(0x2c1b_3c6d);
        let noise = f64::from(mixed ^ (mixed >> 16)) / f64::from(u32::MAX) - 0.5;
        (0.3 * (n as f64 * 0.098).sin() + 0.25 * noise) as f32
    });
    let map: TimeMap<Seconds> = TimeMap::new([Segment {
        start: Seconds::new(0.0),
        source: Seconds::new(0.0),
        slope: SecondsPerSecond::new(speed).unwrap(),
    }])
    .unwrap();
    let transport = Publisher::new(playing(0, 0.0));
    let built = Built::Kept(VocoderSettings::new());
    let (mut node, handle) = memory_clip(ChannelMap::MONO, &transport, built);
    let layout = SampleLayout::new(Samples::new(FRAMES)).unwrap();
    let value = ClipValue::new(ClipAudio::Float(take), layout, Beat::new(0.0)).with_map(map);
    handle.set(value).unwrap();
    ClipTestSetup::over(&mut node, handle, transport)
}

/// Blocks of `piece` frames up to frame `to`, the last shorter.
fn render_to(setup: &mut Setup, to: usize, piece: usize) {
    while setup.frame() < to {
        setup.block(piece.min(to - setup.frame()));
    }
}

/// `script`, given the frames a block, renders the same bits whatever they are.
#[track_caller]
fn same_by_any_block(context: &str, script: impl Fn(usize) -> Vec<f64>) {
    let out = script(64);
    assert!(out.iter().any(|x| x.abs() > 0.1), "{context}");
    for piece in [1, 7, 480, 512] {
        let pieces = script(piece);
        let differ: Vec<usize> = (0..out.len())
            .filter(|&n| pieces[n].to_bits() != out[n].to_bits())
            .collect();
        let most = differ
            .iter()
            .map(|&n| (pieces[n] - out[n]).abs())
            .fold(0.0, f64::max);
        assert!(
            differ.is_empty(),
            "{context}, blocks of {piece}: {} frames differ from {:?}, by {most:e} at most",
            differ.len(),
            differ.first(),
        );
    }
}

/// A start that was not primed for, and a seek queued `ahead` frames after it.
fn a_seek_after_a_start(ahead: usize, piece: usize) -> Vec<f64> {
    let mut setup = stretched(2.0);
    render_to(&mut setup, 20_000, 64);
    setup.roll_at(1.0);
    setup.command(Command::Seek {
        to: Beat::new(3.0),
        at: At::Frame(Frame::new((20_000 + ahead) as u64)),
    });
    render_to(&mut setup, 34_000, piece);
    setup.out.swap_remove(0)
}

/// Where the vocoder has taken over from the source, the frames are its own, to the bit.
#[test]
fn past_a_takeover_the_output_is_the_vocoders_by_any_block() {
    same_by_any_block("a seek 1 000 frames on", |piece| {
        a_seek_after_a_start(1_000, piece)
    });
}

/// A start not primed for, in a loop that wraps `ahead` frames on and is off after that: no jump is
/// soon once the wrap is behind, and the vocoder takes over from a frame that follows from the
/// start and the loop.
fn a_wrap_after_a_start(ahead: usize, piece: usize) -> Vec<f64> {
    let mut setup = stretched(2.0);
    render_to(&mut setup, 20_000, 64);
    setup.roll_at(1.0);
    setup.command(loop_of(Some((0.0, 1.0 + ahead as f64 / 24_000.0))));
    setup.command(Command::Loop {
        region: None,
        at: At::Frame(Frame::new((20_000 + ahead + 500) as u64)),
    });
    render_to(&mut setup, 34_000, piece);
    setup.out.swap_remove(0)
}

#[test]
fn a_takeover_put_off_by_a_wrap_is_at_the_same_frame_by_any_block() {
    for ahead in [1_000, 1_500, 2_345, 3_000] {
        same_by_any_block(&format!("a wrap {ahead} frames on"), |piece| {
            a_wrap_after_a_start(ahead, piece)
        });
    }
}

/// A queued seek, or a loop's wrap, is primed for as far as the frames composed have gone, not as
/// far as the last call.
#[test]
fn a_jump_is_primed_for_by_the_same_frame_by_any_block() {
    for ahead in [100, 700, 3_500, 5_000] {
        same_by_any_block(&format!("a seek {ahead} frames on"), |piece| {
            a_seek_after_a_start(ahead, piece)
        });
        same_by_any_block(&format!("a wrap {ahead} frames past a beat"), |piece| {
            let mut setup = stretched(2.0);
            render_to(&mut setup, 20_000, 64);
            setup.roll_at(1.0);
            setup.command(loop_of(Some((1.0, 2.0 + ahead as f64 / 24_000.0))));
            render_to(&mut setup, 110_000, piece);
            setup.out.swap_remove(0)
        });
    }
}

/// A stop, then a play while the vocoder is still primed for where the transport stood.
#[test]
fn a_play_soon_after_a_stop_is_the_same_by_any_block() {
    let run = |piece: usize| {
        let mut setup = stretched(2.0);
        render_to(&mut setup, 9_160, 64);
        setup.stop_on(0.0);
        render_to(&mut setup, 12_160, piece);
        setup.roll_at(0.0);
        render_to(&mut setup, 24_160, piece);
        let lost = setup.handle.readings.unprepared_starts.get().lost;
        (setup.out.swap_remove(0), lost)
    };
    let (out, lost) = run(64);
    for piece in [1, 7, 100, 480, 512] {
        let (by_pieces, lost_by_pieces) = run(piece);
        assert_eq!(lost_by_pieces, lost, "blocks of {piece}");
        assert!(by_pieces == out, "blocks of {piece}");
    }
}

/// A seek while it sounds, and a slower tempo told `later` frames after it.
fn a_tempo_after_a_seek(later: usize, piece: usize) -> Vec<f64> {
    let mut setup = stretched(0.5);
    render_to(&mut setup, 9_216, piece);
    setup.seek(0.25);
    render_to(&mut setup, 9_216 + later, piece);
    setup.command(Command::Tempo {
        map: TempoMap::constant(Bpm::new(96.0).unwrap()),
        at: At::NextBlock,
    });
    render_to(&mut setup, 18_216, piece);
    setup.out.swap_remove(0)
}

#[test]
fn a_tempo_soon_after_a_seek_is_the_same_by_any_block() {
    let differ: Vec<(usize, usize)> = (0..1_600)
        .step_by(8)
        .flat_map(|later| {
            let out = a_tempo_after_a_seek(later, 64);
            assert!(out.iter().any(|x| x.abs() > 0.1), "{later}");
            [1, 16]
                .into_iter()
                .filter(move |&piece| a_tempo_after_a_seek(later, piece) != out)
                .map(move |piece| (later, piece))
        })
        .collect();
    assert_eq!(differ, [], "frames after the seek, frames a block");
}
