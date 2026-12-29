//! The converted audio against the signal it is at the new rate, and what a conversion
//! refuses.
//!
//! The figures are measured on the resampler (`rubato` 5.2.0's `Fft`, a `BlackmanHarris2`
//! window, a block of at least 4096 frames at the lower rate), at a sine of amplitude 0.5 away
//! from its ends: up to 0.99 of the lower Nyquist frequency the output is within 7e-10 of the
//! analytic sine in `f64` and 1.9e-6 in `f32`; above the new Nyquist frequency what comes out
//! is under -153 dB of the input in `f64` and -130 dB in `f32`. The bounds below leave room
//! over those.

use tutti_buffers::{AudioBuf, ChannelCount, ChannelMap, Float, Interleaved, Origin, SignalSpec};
use tutti_nodes_stream::{Conversion, ConversionError, MemorySource};
use tutti_units::{SampleRate, Samples};

use crate::support::{
    AMPLITUDE, Refusing, Script, convert, empty_sink, mono, plane, rate, sine, sine_at,
};

/// The output frames left out at each end, where the signal's start and stop, which hold every
/// frequency, are filtered.
const EDGE: usize = 10_000;

/// The level of the sine of `hz` in `samples`, frame `EDGE` first, fitted by least squares, over
/// the amplitude put in, in decibels.
fn level_db(samples: &[f64], hz: f64, sample_rate: u32) -> f64 {
    let (mut ss, mut cc, mut sc, mut ys, mut yc) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (i, &y) in samples.iter().enumerate() {
        let phase = std::f64::consts::TAU * hz * (i + EDGE) as f64 / f64::from(sample_rate);
        let (s, c) = phase.sin_cos();
        ss += s * s;
        cc += c * c;
        sc += s * c;
        ys += y * s;
        yc += y * c;
    }
    let determinant = ss * cc - sc * sc;
    let a = (ys * cc - yc * sc) / determinant;
    let b = (yc * ss - ys * sc) / determinant;
    20.0 * (a.hypot(b) / AMPLITUDE).log10()
}

fn sine_keeps_its_figures<F: Float + rubato::Sample>(bound: f64) {
    // The last frequency of each pair is 0.99 of the lower Nyquist frequency.
    for (from, to, hz) in [
        (44_100, 48_000, 1_000.0),
        (44_100, 48_000, 21_829.5),
        (48_000, 44_100, 1_000.0),
        (48_000, 44_100, 21_829.5),
        (96_000, 48_000, 1_000.0),
        (96_000, 48_000, 23_760.0),
        (22_050, 96_000, 10_914.75),
    ] {
        let out = convert::<F>(&sine(hz, from, from as usize / 2), from, to);
        let middle = &out[EDGE..out.len() - EDGE];
        // The same frequency, level and phase at the new rate, with nothing else in it.
        let error = middle
            .iter()
            .enumerate()
            .map(|(i, &y)| (y - sine_at(hz, to, i + EDGE)).abs())
            .fold(0.0, f64::max);
        assert!(error < bound, "{hz} Hz, {from} to {to}: off by {error:e}");
        let level = level_db(middle, hz, to);
        assert!(level.abs() < 1e-4, "{hz} Hz, {from} to {to}: {level:e} dB");
    }
}

#[test]
fn a_sine_keeps_its_frequency_and_level() {
    sine_keeps_its_figures::<f64>(2e-9);
    sine_keeps_its_figures::<f32>(5e-6);
}

#[test]
fn channels_are_converted_each_on_its_own() {
    let frames: Vec<f64> = (0..22_050)
        .flat_map(|n| [sine_at(500.0, 44_100, n), sine_at(3_000.0, 44_100, n)])
        .collect();
    let view = Interleaved::new(&frames, ChannelCount::STEREO).expect("whole frames");
    let audio = AudioBuf::from_interleaved(rate(44_100), view);
    let sink = AudioBuf::<f64>::new(ChannelCount::STEREO, rate(48_000));
    let out = Conversion::<f64, _, _>::new(MemorySource::new(audio), sink)
        .expect("a conversion")
        .run()
        .expect("the conversion runs");
    for (channel, hz) in [(0, 500.0), (1, 3_000.0)] {
        let out = plane(&out, channel);
        for (i, &y) in out.iter().enumerate().take(out.len() - EDGE).skip(EDGE) {
            assert!(
                (y - sine_at(hz, 48_000, i)).abs() < 2e-9,
                "channel {channel}"
            );
        }
    }
}

fn an_alias_stays_under<F: Float + rubato::Sample>(bound_db: f64) {
    for (from, to, hz) in [
        (96_000, 48_000, 24_001.0),
        (96_000, 48_000, 30_000.0),
        (96_000, 48_000, 47_000.0),
        (48_000, 44_100, 22_200.0),
        (48_000, 44_100, 23_000.0),
    ] {
        let out = convert::<F>(&sine(hz, from, from as usize / 2), from, to);
        let peak = out[EDGE..out.len() - EDGE]
            .iter()
            .fold(0.0f64, |peak, y| peak.max(y.abs()));
        let db = 20.0 * (peak / AMPLITUDE).log10();
        assert!(db < bound_db, "{hz} Hz, {from} to {to}: {db:.1} dB");
    }
}

#[test]
fn an_alias_above_the_new_nyquist_frequency_is_stopped() {
    an_alias_stays_under::<f64>(-150.0);
    an_alias_stays_under::<f32>(-120.0);
}

#[test]
fn a_click_lands_on_its_converted_frame() {
    // (from, to, the click's frame, the same time at the new rate)
    for (from, to, at, converted) in [
        (44_100, 48_000, 1_470, 1_600),
        (48_000, 44_100, 1_600, 1_470),
        (96_000, 48_000, 3_000, 1_500),
        (48_000, 96_000, 3_000, 6_000),
        (44_100, 48_000, 0, 0),
    ] {
        let mut input = vec![0.0; 8_820];
        input[at] = 1.0;
        let out = convert::<f64>(&input, from, to);
        let peak = (0..out.len())
            .max_by(|&a, &b| out[a].abs().total_cmp(&out[b].abs()))
            .expect("frames");
        assert_eq!(peak, converted, "{from} to {to}");
        // A linear-phase response is symmetric about the click's own time, so a delay that
        // left a part of a frame would show here.
        for d in 1..=8 {
            if converted >= d {
                let (before, after) = (out[converted - d], out[converted + d]);
                assert!((before - after).abs() < 1e-12, "{from} to {to}, {d} away");
            }
        }
    }
}

#[test]
fn a_source_is_followed_by_silence() {
    // The same signal with its silence stated: one and a half blocks, then zeros.
    for (from, to, converted) in [(44_100, 48_000, 6_531), (48_000, 44_100, 5_513)] {
        let signal = sine(1_000.0, from, 6_000);
        let mut followed = signal.clone();
        followed.resize(30_000, 0.0);
        let out = convert::<f64>(&signal, from, to);
        assert_eq!(out.len(), converted);
        let stated = convert::<f64>(&followed, from, to);
        assert!(out[..] == stated[..converted], "{from} to {to}");
    }
}

#[test]
fn the_length_is_the_ratio_of_the_length_rounded_up() {
    // (from, to, the source's frames, the converted frames)
    for (from, to, frames, converted) in [
        (44_100, 48_000, 1, 2),
        (44_100, 48_000, 147, 160),
        (44_100, 48_000, 148, 162),
        (44_100, 48_000, 1_000, 1_089),
        (44_100, 48_000, 44_101, 48_002),
        (48_000, 44_100, 1_000, 919),
        (96_000, 48_000, 3, 2),
        (48_000, 96_000, 4_096, 8_192),
        (8_000, 768_000, 5, 480),
    ] {
        let source = MemorySource::new(mono::<f32>(&vec![0.25; frames], from));
        let conversion =
            Conversion::<f32, _, _>::new(source, empty_sink(to)).expect("a conversion");
        assert_eq!(
            conversion.length(),
            Samples::new(converted),
            "{from} to {to}"
        );
        let out = conversion.run().expect("the conversion runs");
        assert_eq!(
            out.frames(),
            Samples::new(converted),
            "{from} to {to}, {frames}"
        );
    }
}

fn session_rate_is_untouched<F: Float + rubato::Sample>(samples: &[F], bits: impl Fn(F) -> u64) {
    // A rate that is no whole number is copied too: nothing is resampled.
    for hz in [48_000.0, 48_000.0 / 1.001] {
        let at = SampleRate::new(hz).expect("a rate");
        let audio = AudioBuf::from_mono(at, samples);
        let sink = AudioBuf::<F>::new(ChannelCount::MONO, at);
        let out = Conversion::<F, _, _>::new(MemorySource::new(audio), sink)
            .expect("a conversion")
            .run()
            .expect("the conversion runs");
        let got: Vec<u64> = out.as_planes().plane(0).iter().map(|&x| bits(x)).collect();
        let put: Vec<u64> = samples.iter().map(|&x| bits(x)).collect();
        assert_eq!(got, put, "{hz} Hz");
    }
}

#[test]
fn a_source_at_the_sinks_rate_comes_out_bit_for_bit() {
    let mut narrow: Vec<f32> = (0..20_000u16)
        .map(|n| (f32::from(n) * 0.7).sin() * 3.0)
        .collect();
    narrow[..6].copy_from_slice(&[
        -0.0,
        f32::MIN_POSITIVE / 8.0,
        f32::NAN,
        f32::INFINITY,
        f32::MAX,
        -1.0,
    ]);
    session_rate_is_untouched(&narrow, |x| u64::from(x.to_bits()));
    let wide: Vec<f64> = narrow.iter().map(|&x| f64::from(x) / 3.0).collect();
    session_rate_is_untouched(&wide, f64::to_bits);
}

/// A damaged file can hold any bits. What is not near them comes out as it does without them.
#[test]
fn a_sample_that_is_no_number_or_too_large_spoils_only_the_audio_around_it() {
    const BAD: usize = 50_000;
    let clean = sine(440.0, 44_100, 100_000);
    let want = convert::<f32>(&clean, 44_100, 48_000);
    for bad in [f64::NAN, f64::INFINITY, f64::from(f32::MAX)] {
        let mut samples = clean.clone();
        samples[BAD] = bad;
        let got = convert::<f32>(&samples, 44_100, 48_000);
        assert_eq!(got.len(), want.len(), "{bad}");
        // A bad sample spoils the output of two blocks of the FFT, 8,960 frames at these rates.
        let at = BAD * 160 / 147;
        assert_eq!(got[..at - 15_000], want[..at - 15_000], "before {bad}");
        assert_eq!(got[at + 15_000..], want[at + 15_000..], "after {bad}");
    }
}

#[test]
fn an_empty_source_writes_nothing() {
    for to in [44_100, 48_000] {
        let source = Script::<f32>::new(&[], 44_100);
        let conversion =
            Conversion::<f32, _, _>::new(source, Refusing::new(to, 0)).expect("a conversion");
        assert_eq!(conversion.length(), Samples::ZERO);
        let sink = conversion.run().expect("no write is refused: none is made");
        assert_eq!(sink.frames, 0);
    }
}

#[test]
fn what_cannot_be_converted_is_refused() {
    let source = || MemorySource::new(mono::<f32>(&[0.0; 4], 44_100));
    let refused = |sink: AudioBuf<f32>| {
        Conversion::<f32, _, _>::new(source(), sink)
            .map(|_| ())
            .expect_err("refused")
    };
    assert_eq!(
        refused(AudioBuf::new(ChannelCount::STEREO, rate(48_000))),
        ConversionError::Channels {
            source_map: Box::new(ChannelMap::MONO),
            sink_map: Box::new(ChannelMap::STEREO)
        }
    );
    // A part of a hertz, and a ratio whose block would pass 2^22 frames.
    for to in [
        SampleRate::new(48_000.5),
        SampleRate::new(4_000_000_000.0),
        SampleRate::new(1e12),
    ] {
        let to = to.expect("a rate");
        assert_eq!(
            refused(AudioBuf::new(ChannelCount::MONO, to)),
            ConversionError::Rates {
                source_rate: rate(44_100),
                sink_rate: to
            }
        );
    }
    let none = SignalSpec::new(ChannelMap::EMPTY, rate(48_000));
    let mut silent = Script::<f32>::new(&[], 44_100);
    silent.spec.channels = ChannelMap::EMPTY;
    let sink = AudioBuf::<f32>::with_spec(none, Origin::Guessed);
    assert_eq!(
        Conversion::<f32, _, _>::new(silent, sink)
            .map(|_| ())
            .expect_err("refused"),
        ConversionError::NoChannels
    );
    let mut endless = Script::<f32>::new(&[], 44_100);
    endless.frames = usize::MAX;
    assert_eq!(
        Conversion::<f32, _, _>::new(endless, empty_sink::<f32>(48_000))
            .map(|_| ())
            .expect_err("refused"),
        ConversionError::TooLong
    );
}
