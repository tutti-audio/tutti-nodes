//! The sound of a response: the output against the direct convolution, the latency and the tail a
//! node declares against their closed forms, and the responses that are refused.

use crate::support::{RATE, Rig, cut, direct, matrix, mono, noise, response, swap, taps};
use tutti_buffers::{ChannelCount, ChannelMap, Planes};
use tutti_dsp_fir::{FirDesign, FirResponse};
use tutti_dsp_spatial::{CrosstalkDesign, CrosstalkFilters, HrtfMeasurement};
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{PrepareError, RenderConfig, RenderMode};
use tutti_nodes_contract::assert_near;
use tutti_nodes_convolution::{
    Convolver, Head, ImpulseResponse, MatrixImpulseResponse, PartitionedResponseError,
    Partitioning, RefusedResponse, ResponseError, ResponseRefused,
};
use tutti_units::{Azimuth, Direction, Elevation, Hz, SampleRate, Samples};

const P: usize = 16;

/// The output of a mono convolver on `h` over `frames` frames of noise, against the direct
/// convolution with `h` delayed by `latency`.
fn assert_convolves(h: &[f64], head: Head, frames: usize) {
    let latency = match head {
        Head::Direct => 0,
        Head::Latent => P,
    };
    let (mut node, _) = mono(h, cut(P, head), 0, 0);
    let out = Rig::new(&mut node).stream(frames / 37, 37, |_, n| noise(0, n));
    for (n, &y) in out.iter().enumerate() {
        let want = direct(|k| noise(0, k), h, latency, n);
        assert_near(y, want, 1e-12, &format!("frame {n} of {head:?}"));
    }
}

#[test]
fn a_delta_gives_the_input_delayed_by_the_latency() {
    // With a direct head the delta is one multiply: the very bits.
    let (mut node, _) = mono(&[1.0], cut(P, Head::Direct), 0, 0);
    let out = Rig::new(&mut node).stream(4, 40, |_, n| noise(0, n));
    for (n, &y) in out.iter().enumerate() {
        assert_eq!(y.to_bits(), noise(0, n).to_bits(), "frame {n}");
    }
    assert_convolves(&[1.0], Head::Latent, 370);
}

#[test]
fn a_delayed_delta_puts_the_sound_at_the_latency_and_the_delay() {
    for delay in [0, P - 1, P, P + 1, 3 * P + 5] {
        for head in [Head::Direct, Head::Latent] {
            assert_convolves(&taps(delay + 1, &[(delay, 1.0)]), head, 370);
        }
    }
}

#[test]
fn two_taps_about_a_partition_boundary_are_the_direct_convolution() {
    for second in [P - 1, P, P + 1] {
        for head in [Head::Direct, Head::Latent] {
            assert_convolves(&taps(second + 1, &[(0, 1.0), (second, 0.5)]), head, 370);
        }
    }
}

#[test]
fn each_channel_is_convolved_with_its_own_path_or_with_the_one_shared() {
    let paths: [&[f64]; 2] = [&[1.0, 0.0, 0.0], &[0.0, 0.0, 0.5]];
    for (responses, gains) in [
        (response(&paths, cut(P, Head::Direct)), [(0, 1.0), (2, 0.5)]),
        (
            response(&paths[1..], cut(P, Head::Direct)),
            [(2, 0.5), (2, 0.5)],
        ),
    ] {
        let (mut node, _) = Convolver::new(ChannelMap::STEREO, responses, swap(0, 0)).unwrap();
        let out = Rig::new(&mut node).run(64, noise);
        for (c, (delay, gain)) in gains.into_iter().enumerate() {
            for (n, &y) in out[c].iter().enumerate().skip(delay) {
                assert_near(y, gain * noise(c, n - delay), 1e-12, "a channel");
            }
        }
    }
}

#[test]
fn a_matrix_sums_into_each_output_the_paths_from_every_input() {
    // [LL, LR, RL, RR], each a gain at a delay of its own.
    let paths = [(3, 1.0), (P + 2, 0.5), (7, 0.25), (2 * P + 1, -0.75)];
    let planes: Vec<Vec<f64>> = paths.iter().map(|&at| taps(3 * P, &[at])).collect();
    let planes: Vec<&[f64]> = planes.iter().map(Vec::as_slice).collect();
    let response = matrix(2, 2, &planes, cut(P, Head::Direct));
    let (mut node, _) =
        Convolver::from_matrix(ChannelMap::STEREO, ChannelMap::STEREO, response, swap(0, 0))
            .unwrap();
    let mut rig = Rig::new(&mut node);
    // An impulse on the left, and one on the right later.
    let out = rig.run(128, |c, n| f64::from(n == if c == 0 { 0 } else { 64 }));
    for (path, &(delay, gain)) in paths.iter().enumerate() {
        let (from, to) = (path / 2, path % 2);
        assert_near(out[to][from * 64 + delay], gain, 1e-12, "a path");
    }
    let sum: f64 = out.iter().flatten().map(|y| y.abs()).sum();
    assert_near(sum, 2.5, 1e-9, "nothing else sounds");
}

#[test]
fn the_latency_declared_is_the_partition_or_none_and_the_delay_of_the_taps() {
    for (head, delay, want) in [
        (Head::Direct, 0, 0),
        (Head::Latent, 0, P),
        (Head::Direct, 9, 9),
        (Head::Latent, 9, P + 9),
    ] {
        let response: ImpulseResponse<f64> = response(&[&[1.0]], cut(P, head));
        let response = response.with_delay(Samples::new(delay)).unwrap();
        let (mut node, _) = Convolver::new(ChannelMap::MONO, response, swap(0, 0)).unwrap();
        let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
        assert_eq!(
            declaration.latency().get(),
            Samples::new(want),
            "{head:?} {delay}"
        );
    }
}

#[test]
fn the_default_partitioning_is_512_frames_with_no_latency() {
    let cut = Partitioning::default();
    assert_eq!((cut.partition, cut.head), (Samples::new(512), Head::Direct));
}

#[test]
fn a_linear_phase_equalizer_declares_its_centre_and_gains_as_its_taps_do() {
    let fir = FirDesign::new(
        FirResponse::LowPass {
            cutoff: Hz::new(4_000.0),
        },
        Hz::new(2_000.0),
    )
    .design(RATE)
    .unwrap();
    let eq: ImpulseResponse<f64> = response(&[fir.taps()], cut(P, Head::Direct));
    let eq = eq.with_delay(fir.delay()).unwrap();
    assert_eq!(eq.latency().get().get(), (fir.taps().len() - 1) / 2);
    let (mut node, _) = Convolver::new(ChannelMap::MONO, eq, swap(0, 0)).unwrap();
    // A tone at an eighth of the rate, past the cutoff's twelfth, read once the taps are full.
    let cycles = 0.125;
    let tone = |_, n: usize| (std::f64::consts::TAU * cycles * n as f64).sin();
    let out = Rig::new(&mut node).stream(16, 64, tone);
    let delay = fir.delay().get();
    let gain: f64 = fir
        .taps()
        .iter()
        .enumerate()
        .map(|(k, h)| h * (std::f64::consts::TAU * cycles * (k as f64 - delay as f64)).cos())
        .sum();
    for (n, &y) in out.iter().enumerate().skip(fir.taps().len()) {
        assert_near(y, gain * tone(0, n - delay), 1e-9, "the tone");
    }
}

#[test]
fn a_crosstalk_cancellers_taps_are_the_paths_of_a_matrix() {
    // A head's shadow: the far ear hears each loudspeaker 3 frames late at 0.7.
    let direction = |azimuth| Direction::new(Azimuth::new(azimuth), Elevation::default());
    let (mut near, mut far) = ([0.0f64; 8], [0.0f64; 8]);
    near[0] = 1.0;
    far[3] = 0.7;
    let left = HrtfMeasurement {
        direction: direction(30.0),
        left: &near[..],
        right: &far[..],
    };
    let right = HrtfMeasurement {
        direction: direction(-30.0),
        left: &far[..],
        right: &near[..],
    };
    let design = CrosstalkDesign::new(Samples::new(256));
    let filters = CrosstalkFilters::design(&left, &right, RATE, RATE, &design).unwrap();
    let mut planes = Vec::new();
    for (input, output) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        planes.push(filters.taps(input, output).unwrap().to_vec());
    }
    let planes: Vec<&[f64]> = planes.iter().map(Vec::as_slice).collect();
    let response = matrix(2, 2, &planes, Partitioning::default());
    let response = response.with_delay(filters.delay()).unwrap();
    assert_eq!(response.latency().get(), filters.delay());
    let (mut node, _) =
        Convolver::from_matrix(ChannelMap::STEREO, ChannelMap::STEREO, response, swap(0, 0))
            .unwrap();
    let out = Rig::new(&mut node).run(512, |c, n| f64::from(c == 0 && n == 0));
    for (output, heard) in out.iter().enumerate() {
        for (n, &y) in heard.iter().enumerate() {
            let want = filters
                .taps(0, output)
                .unwrap()
                .get(n)
                .copied()
                .unwrap_or(0.0);
            assert_near(y, want, 1e-9, "a tap of the left input");
        }
    }
}

/// The frames a mono convolver on `response` is called for after an impulse, in blocks of one.
fn called_after_an_impulse(response: ImpulseResponse<f64>) -> usize {
    let (mut node, _) = Convolver::new(ChannelMap::MONO, response, swap(0, 0)).unwrap();
    let mut rig = Rig::new(&mut node);
    rig.run(1, |_, _| 1.0);
    (0..2_000)
        .take_while(|_| {
            rig.run(1, |_, _| 0.0);
            !rig.is_skipped()
        })
        .count()
}

#[test]
fn a_node_is_called_for_the_tail_of_its_response_to_the_floor() {
    // h[n] = 0.9^n for 400 frames: S(k) = (0.9^k - 0.9^400) / 0.1 and S(0) is about 10, so the
    // floor is 1e-6 of the input's peak, first under it at k = ceil(ln(1e-7) / ln(0.9)) = 153.
    // The response's tail is the latency and k - 1. The node counts the latency it declares
    // before the tail, so the latent head is called one latency longer than it must be, until
    // the tail of `tutti-dsp`'s convolver leaves the latency out.
    let h: Vec<f64> = (0..400).map(|n| 0.9_f64.powi(n)).collect();
    let n = (1e-7_f64.ln() / 0.9_f64.ln()).ceil() as usize;
    assert_eq!(n, 153);
    assert_eq!(
        called_after_an_impulse(response(&[&h], cut(P, Head::Direct))),
        n - 1
    );
    assert_eq!(
        called_after_an_impulse(response(&[&h], cut(P, Head::Latent))),
        P + P + n - 1
    );
}

#[test]
fn taps_under_the_floor_add_no_tail() {
    let h = taps(100, &[(0, 1.0), (99, 1e-7)]);
    // The one call after the impulse, which reports: no tail to run.
    assert_eq!(
        called_after_an_impulse(response(&[&h], cut(P, Head::Direct))),
        1
    );
}

#[test]
fn a_tail_is_the_longest_of_the_paths() {
    let paths: [&[f64]; 2] = [&taps(100, &[(9, 1.0)]), &taps(100, &[(60, 1.0)])];
    let (mut node, _) = Convolver::new(
        ChannelMap::STEREO,
        response(&paths, cut(P, Head::Direct)),
        swap(0, 0),
    )
    .unwrap();
    let mut rig = Rig::new(&mut node);
    rig.run(1, |_, _| 1.0);
    let called = (0..2_000)
        .take_while(|_| {
            rig.run(1, |_, _| 0.0);
            !rig.is_skipped()
        })
        .count();
    assert_eq!(called, 60);
}

#[test]
fn a_graph_at_another_rate_is_refused_by_name() {
    let (mut node, _) = mono(&[1.0], Partitioning::default(), 0, 0);
    let config = RenderConfig::new(
        SampleRate::HZ_44100,
        tutti_buffers::MaxBlock::new(Samples::new(512)).unwrap(),
        RenderMode::Realtime,
    );
    let Err(PrepareError::Failed(cause)) = prepare_alone(&mut node, &config).map(|_| ()) else {
        panic!("a graph at 44.1 kHz took a response made at 48 kHz");
    };
    assert_eq!(
        cause.downcast_ref::<ResponseRefused>(),
        Some(&ResponseRefused::Rate {
            rate: SampleRate::HZ_44100,
            found: RATE,
        })
    );
}

#[test]
fn a_set_the_node_cannot_take_is_refused_and_given_back() {
    let (_node, handle) = mono(&[1.0], cut(P, Head::Direct), 64, 0);
    let at = |rate| {
        ImpulseResponse::<f64>::new(&Planes::mono(&[1.0]), rate, cut(P, Head::Direct)).unwrap()
    };
    let refused = |response: ImpulseResponse<f64>| {
        let frames = response.len();
        match handle.set(response) {
            Err(RefusedResponse { response, reason }) => {
                assert_eq!(response.len(), frames, "the response comes back");
                reason
            }
            other => panic!("not refused: {other:?}"),
        }
    };
    assert!(matches!(
        refused(at(SampleRate::HZ_44100)),
        ResponseRefused::Rate { .. }
    ));
    let long = taps(65 + P, &[(0, 1.0)]);
    assert!(matches!(
        refused(response(&[&long], cut(P, Head::Direct))),
        ResponseRefused::TooLong { .. }
    ));
    assert!(matches!(
        refused(response(&[&[1.0]], cut(2 * P, Head::Direct))),
        ResponseRefused::Partition { .. }
    ));
    assert!(matches!(
        refused(response(&[&[1.0]], cut(P, Head::Latent))),
        ResponseRefused::Latency { .. }
    ));
    let delayed: ImpulseResponse<f64> = response(&[&[1.0]], cut(P, Head::Direct));
    assert!(matches!(
        refused(delayed.with_delay(Samples::new(1)).unwrap()),
        ResponseRefused::Latency { .. }
    ));
    assert!(matches!(
        refused(response(&[&[1.0], &[1.0]], cut(P, Head::Direct))),
        ResponseRefused::Channels { .. }
    ));
    // 64 frames, the longest the node was made for, are taken.
    handle
        .set(response(&[&taps(64, &[(63, 1.0)])], cut(P, Head::Direct)))
        .unwrap();
}

#[test]
fn a_response_that_is_not_of_the_nodes_widths_is_refused() {
    let three: ImpulseResponse<f64> = response(&[&[1.0], &[1.0], &[1.0]], cut(P, Head::Direct));
    assert!(matches!(
        Convolver::new(ChannelMap::STEREO, three, swap(0, 0)),
        Err(ResponseError::Refused(ResponseRefused::Channels { .. }))
    ));
    for (input, output) in [
        (ChannelMap::MONO, ChannelMap::STEREO),
        (ChannelMap::STEREO, ChannelMap::MONO),
    ] {
        let two_two = matrix(
            2,
            2,
            &[&[1.0], &[0.0], &[0.0], &[1.0]],
            cut(P, Head::Direct),
        );
        assert!(matches!(
            Convolver::from_matrix(input, output, two_two, swap(0, 0)),
            Err(ResponseError::Refused(ResponseRefused::Channels { .. }))
        ));
    }
}

/// A refusal names the node's two widths and the response's two, whichever side does not match.
#[test]
fn a_channel_refusal_names_both_widths_of_each_side() {
    for (input, output) in [
        (ChannelMap::MONO, ChannelMap::STEREO),
        (ChannelMap::STEREO, ChannelMap::MONO),
    ] {
        let two_two = matrix(
            2,
            2,
            &[&[1.0], &[0.0], &[0.0], &[1.0]],
            cut(P, Head::Direct),
        );
        let refused = Convolver::from_matrix(input, output, two_two, swap(0, 0))
            .map(|_| ())
            .unwrap_err();
        assert_eq!(
            refused,
            ResponseError::Refused(ResponseRefused::Channels {
                inputs: input.channels(),
                outputs: output.channels(),
                found_inputs: ChannelCount::STEREO,
                found_outputs: ChannelCount::STEREO,
            })
        );
    }
}

#[test]
fn taps_that_cannot_be_transformed_are_refused() {
    let build = |taps: &[f64]| {
        ImpulseResponse::<f64>::new(&Planes::mono(taps), RATE, Partitioning::default()).map(|_| ())
    };
    for bad in [f64::NAN, f64::INFINITY] {
        assert_eq!(
            build(&[1.0, bad]),
            Err(ResponseError::Partitioned(
                PartitionedResponseError::NotFinite { frame: 1 }
            ))
        );
    }
    assert_eq!(
        build(&[]),
        Err(ResponseError::Partitioned(
            PartitionedResponseError::EmptyResponse
        ))
    );
    let none = Planes::new(&[] as &[f64], ChannelCount::EMPTY).unwrap();
    assert!(matches!(
        ImpulseResponse::<f64>::new(&none, RATE, Partitioning::default()),
        Err(ResponseError::NoChannels)
    ));
    let three = Planes::new(&[1.0, 1.0, 1.0], ChannelCount::clamped(3)).unwrap();
    assert!(matches!(
        MatrixImpulseResponse::<f64>::new(
            ChannelCount::STEREO,
            ChannelCount::STEREO,
            &three,
            RATE,
            Partitioning::default()
        ),
        Err(ResponseError::Matrix(_))
    ));
}
