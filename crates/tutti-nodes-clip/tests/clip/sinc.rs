//! The sinc: what it keeps and what it takes out above speed 1.

use crate::clip_test_setup::*;
use core::f64::consts::TAU;
use tutti_nodes_clip::{ClipAudio, ClipInterpolation};
use tutti_timeline::{SecondsPerSecond, Segment, TimeMap};
use tutti_units::Seconds;

/// The amplitude, from the mean square, of a clip reading a sine of `cycles` a source frame at speed `speed`, over the
/// frames well inside the file.
fn amplitude(cycles: f64, speed: f64, interpolation: ClipInterpolation) -> f64 {
    let take = audio(60_000, 1, |n, _| (TAU * cycles * n as f64).sin() as f32);
    let map = TimeMap::<Seconds>::new([Segment {
        start: Seconds::new(0.0),
        source: Seconds::new(0.0),
        slope: SecondsPerSecond::new(speed).unwrap(),
    }])
    .unwrap();
    let value = clip(ClipAudio::Float(take), 0.0)
        .with_map(map)
        .with_interpolation(interpolation);
    let mut setup = ClipTestSetup::mono(playing(0, 0.0), value);
    setup.to(4_000);
    let inner = &setup.mono_out()[100..4_000];
    (2.0 * inner.iter().map(|x| x * x).sum::<f64>() / inner.len() as f64).sqrt()
}

/// A sinc of half-width 8 is, above speed 1, at most -80 dB from `0.72 / speed` cycles a source
/// frame and within 0.1 dB of unity up to `0.35 / speed`. At speed 2 a sine at 0.4 would fold to
/// 0.2 of the output, and a cubic lets it through.
#[test]
fn at_speed_2_the_sinc_takes_out_what_would_fold() {
    assert!(amplitude(0.4, 2.0, ClipInterpolation::Sinc) <= 1e-4);
    assert!(amplitude(0.4, 2.0, ClipInterpolation::Cubic) > 0.5);
    let kept = amplitude(0.15, 2.0, ClipInterpolation::Sinc);
    assert!((0.988..1.012).contains(&kept), "{kept}");
}

/// Past the speed it was built for first, a sinc still band-limits: the kernel follows the
/// fastest segment of the map.
#[test]
fn the_sinc_is_built_for_the_fastest_speed_of_the_clip() {
    assert!(amplitude(0.2, 6.0, ClipInterpolation::Sinc) <= 1e-4);
}
