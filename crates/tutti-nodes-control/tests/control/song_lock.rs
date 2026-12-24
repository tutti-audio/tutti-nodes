//! When a wave run at a song's speed is put on the song's position.

use tutti_music::MeterMap;
use tutti_nodes_control::{SongLock, transport_runs_evenly};
use tutti_tempo::TempoMap;
use tutti_timeline::{LoopRegion, Playback, Transport};
use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};

/// The cycles a frame of one beat at 130 BPM and 48 kHz.
const STEP: f64 = 13.0 / 288_000.0;

#[test]
fn a_wave_is_put_on_the_song_where_it_starts_and_where_the_song_jumps() {
    let mut lock = SongLock::new();
    assert!(lock.follow(0.0, STEP), "a wave that has not run");
    for frame in 1..30_000u64 {
        // The frame of a line reads the line, under a frame behind the frames' own count.
        let past = frame * 13 % 288_000;
        let cycles = (frame * 13 / 288_000) as f64
            + if past < 13 {
                0.0
            } else {
                past as f64 / 288_000.0
            };
        assert!(!lock.follow(cycles, STEP), "frame {frame}");
    }
    assert!(lock.follow(0.5, STEP), "a seek");
    assert!(!lock.follow(0.5 + STEP, STEP));
    // A speed written moves the wave on from where it is.
    assert!(!lock.follow(0.5 + 2.0 * STEP, 2.0 * STEP));
    assert!(!lock.follow(0.5 + 4.0 * STEP, 2.0 * STEP));
}

#[test]
fn frames_passed_at_once_are_the_frames_followed() {
    let mut followed = SongLock::new();
    let mut passed = SongLock::new();
    followed.follow(0.25, STEP);
    passed.follow(0.25, STEP);
    for frame in 1..1_000u32 {
        followed.follow(0.25 + STEP * f64::from(frame), STEP);
    }
    passed.advance(Samples::new(999));
    assert_eq!(followed, passed);
}

#[test]
fn a_wave_is_left_alone_only_where_the_song_runs_at_one_speed() {
    let constant = || {
        Transport::new(
            TempoMap::constant(Bpm::new(120.0).unwrap()),
            MeterMap::default(),
            SampleRate::HZ_48000,
            Samples::new(512),
        )
    };
    let playing = Playback::Playing {
        since: Frame::ZERO,
        from: Beat::ZERO,
        recording: false,
    };
    let region = LoopRegion::new(Beat::new(0.0), Beat::new(2.0)).unwrap();
    let looped = constant().with_loop(Some(region)).unwrap();
    assert!(transport_runs_evenly(&looped), "stopped");
    assert!(!transport_runs_evenly(
        &looped.with_playback(playing).unwrap()
    ));
    assert!(transport_runs_evenly(
        &constant().with_playback(playing).unwrap()
    ));
}
