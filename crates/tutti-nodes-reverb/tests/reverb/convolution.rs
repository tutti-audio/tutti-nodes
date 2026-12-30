//! The convolution reverb: the wet and dry signals against the taps, the pre-delay, the width, the
//! matrix shapes, the response swapped under it, idle and the checks every node passes.

use tutti_buffers::{ChannelCount, ChannelMap, Planes};
use tutti_graph_contract::{
    Change, Gap, InputBlock, Instance, Shape, Source, every_change_wakes,
    first_call_equals_silence_before, idle_is_honest, non_finite_input_does_not_latch,
    output_does_not_depend_on_the_cut, process_does_not_allocate, silent_control_equals_knob,
    sound_between_silences, writes_every_output_sample,
};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::assert_near;
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_convolution::{
    Head, ImpulseResponse, MatrixImpulseResponse, Partitioning, ResponseError, ResponseRefused,
    SwapSettings,
};
use tutti_nodes_reverb::{ConvolutionReverb, ConvolutionReverbControls};
use tutti_units::{Db, SampleRate, Samples, Seconds, StereoWidth};

use crate::support::{BLOCK, RATE, call, channel, config_at, noise_at, played};

/// One signal input and the pre-delay, width, wet and dry control inputs.
const SHAPE: Shape = Shape::new(1, 4);

fn cut(head: Head) -> Partitioning {
    Partitioning {
        partition: Samples::new(16),
        head,
    }
}

/// `len` taps of zeros but for `taps`, each a frame and a value.
fn taps(len: usize, taps: &[(usize, f64)]) -> Vec<f64> {
    let mut out = vec![0.0; len];
    for &(at, value) in taps {
        out[at] = value;
    }
    out
}

fn mono_response(h: &[f64]) -> ImpulseResponse<f64> {
    ImpulseResponse::new(&Planes::mono(h), SampleRate::HZ_48000, cut(Head::Direct)).unwrap()
}

fn swap(fade: usize) -> SwapSettings {
    SwapSettings {
        longest: Samples::new(200),
        fade: Seconds::new(fade as f64 / RATE),
    }
}

type Controls = ConvolutionReverbControls<ImpulseResponse<f64>>;

/// A stereo reverb over `h` and its cells.
fn reverb(h: &[f64]) -> (ConvolutionReverb<f64>, Controls) {
    ConvolutionReverb::new(ChannelMap::STEREO, mono_response(h), swap(0)).unwrap()
}

/// The paths of a matrix, `inputs` by `outputs`, each one plane of `h`, input-major.
fn matrix(inputs: usize, outputs: usize, paths: &[&[f64]]) -> MatrixImpulseResponse<f64> {
    let flat = paths.concat();
    MatrixImpulseResponse::new(
        ChannelCount::clamped(inputs),
        ChannelCount::clamped(outputs),
        &Planes::new(&flat, ChannelCount::clamped(paths.len())).unwrap(),
        SampleRate::HZ_48000,
        cut(Head::Direct),
    )
    .unwrap()
}

/// The two output channels over `blocks` blocks of noise.
fn stereo(node: impl Node<f64> + 'static, shape: Shape, blocks: usize) -> [Vec<f64>; 2] {
    let script = vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); blocks];
    let out = played(Instance::new(node), shape, &script);
    [0, 1].map(|c| channel(&out, BLOCK, 2, c))
}

fn noise(c: usize, n: usize) -> f64 {
    Source::Noise(0.5).sample_at(0, c, n as u64)
}

fn delayed(c: usize, n: usize, by: usize) -> f64 {
    if n < by { 0.0 } else { noise(c, n - by) }
}

#[test]
fn the_output_is_the_wet_convolution_and_the_dry_signal_at_their_levels() {
    let h = taps(40, &[(3, 1.0), (33, -0.5)]);
    let wet_at = |c, n| delayed(c, n, 3) - 0.5 * delayed(c, n, 33);
    let half = Db::new(20.0 * 0.5_f64.log10());
    for (wet, dry, gains) in [
        // The defaults: the wet signal alone.
        (None, None, (1.0, 0.0)),
        (Some(half), Some(Db::new(0.0)), (0.5, 1.0)),
        (Some(Db::FLOOR), Some(half), (0.0, 0.5)),
    ] {
        let (node, controls) = reverb(&h);
        if let Some(wet) = wet {
            controls.wet.store(wet);
        }
        if let Some(dry) = dry {
            controls.dry.store(dry);
        }
        let out = stereo(node, SHAPE, 4);
        for (c, out) in out.iter().enumerate() {
            for (n, &y) in out.iter().enumerate() {
                let want = gains.0 * wet_at(c, n) + gains.1 * noise(c, n);
                assert_near(y, want, 1e-9, "a frame");
            }
        }
    }
}

#[test]
fn the_pre_delay_moves_the_wet_signal_by_exactly_its_frames_and_not_the_dry() {
    for frames in [1, 100, 480] {
        let (node, controls) = reverb(&[1.0]);
        controls.pre_delay.store(Seconds::new(frames as f64 / RATE));
        controls.dry.store(Db::new(0.0));
        let out = stereo(node, SHAPE, 10);
        for (n, &y) in out[0].iter().enumerate() {
            assert_near(y, noise(0, n) + delayed(0, n, frames), 1e-9, "a frame");
        }
    }
}

#[test]
fn a_width_still_ramping_at_the_idle_report_has_arrived_after_the_skip() {
    // The response sounds from its first frame, so what is left of the width's ramp of 16 frames
    // after a skip would be heard. The width is written just before a call of 4 frames, so the
    // ramp has only started when the call reports: the reverb is at rest, having heard nothing.
    // One node is then skipped for 64 blocks; the other is called for all of them.
    const WRITTEN: usize = 4;
    const SILENT: u64 = 64;
    let silence = [0.0f32; BLOCK];
    let resume = (BLOCK + WRITTEN) as u64 + SILENT * BLOCK as u64;
    let (through, none) = ([1.0f32, 0.0], [0.0f32, 0.0]);
    let heard = |skipped: bool| {
        let paths = [through, none, none, through].concat();
        let response = MatrixImpulseResponse::new(
            ChannelCount::STEREO,
            ChannelCount::STEREO,
            &Planes::new(&paths, ChannelCount::clamped(4)).unwrap(),
            SampleRate::HZ_48000,
            cut(Head::Direct),
        )
        .unwrap();
        let (mut node, controls) = ConvolutionReverb::from_matrix(
            ChannelMap::STEREO,
            ChannelMap::STEREO,
            response,
            swap(0),
        )
        .unwrap();
        let mut rig = NodeRig::prepare(&mut node, config_at(SampleRate::HZ_48000)).unwrap();
        call(&mut rig, 0, &silence);
        controls.width.store(StereoWidth::MONO);
        call(&mut rig, BLOCK as u64, &silence[..WRITTEN]);
        assert!(rig.has_reported_idle());
        if !skipped {
            for block in 0..SILENT {
                let at = (BLOCK + WRITTEN) as u64 + block * BLOCK as u64;
                call(&mut rig, at, &silence);
            }
        }
        call(&mut rig, resume, &noise_at(resume, BLOCK)).map(|plane| plane.to_vec())
    };
    let [left, right] = heard(false);
    assert!(left.iter().any(|&y| y != 0.0), "the reverb played nothing");
    assert_eq!(left, right, "a width of zero");
    assert_eq!(heard(true), [left, right]);
}

#[test]
fn a_width_of_zero_gives_two_channels_alike_and_one_leaves_the_response() {
    let (left, right) = (taps(8, &[(0, 1.0)]), taps(8, &[(5, 1.0)]));
    let none = taps(8, &[]);
    let at = |width| {
        let response = matrix(2, 2, &[&left, &none, &none, &right]);
        let (node, controls) = ConvolutionReverb::from_matrix(
            ChannelMap::STEREO,
            ChannelMap::STEREO,
            response,
            swap(0),
        )
        .unwrap();
        controls.width.store(width);
        stereo(node, SHAPE, 2)
    };
    let own = at(StereoWidth::NEUTRAL);
    let mono = at(StereoWidth::MONO);
    for n in 0..2 * BLOCK {
        assert_near(own[0][n], noise(0, n), 1e-9, "left");
        assert_near(own[1][n], delayed(1, n, 5), 1e-9, "right");
        let mid = 0.5 * (noise(0, n) + delayed(1, n, 5));
        assert_near(mono[0][n], mid, 1e-9, "mid on the left");
        assert_near(mono[1][n], mid, 1e-9, "mid on the right");
    }
}

#[test]
fn a_mono_signal_reaches_both_ears_of_a_stereo_room() {
    let (near, far) = (taps(8, &[(1, 1.0)]), taps(8, &[(6, 0.5)]));
    let response = matrix(1, 2, &[&near, &far]);
    let (node, controls) =
        ConvolutionReverb::from_matrix(ChannelMap::MONO, ChannelMap::STEREO, response, swap(0))
            .unwrap();
    controls.dry.store(Db::new(0.0));
    let out = stereo(node, SHAPE, 2);
    for n in 0..2 * BLOCK {
        assert_near(out[0][n], noise(0, n) + delayed(0, n, 1), 1e-9, "left");
        assert_near(
            out[1][n],
            noise(0, n) + 0.5 * delayed(0, n, 6),
            1e-9,
            "right",
        );
    }
}

/// A refusal names the reverb's two widths and the response's two, whichever side does not match.
#[test]
fn a_channel_refusal_names_both_widths_of_each_side() {
    for (input, output, inputs, outputs) in [
        (ChannelMap::MONO, ChannelMap::STEREO, 1, 1),
        (ChannelMap::STEREO, ChannelMap::MONO, 1, 1),
    ] {
        let response = matrix(inputs, outputs, &[&taps(8, &[(1, 1.0)])]);
        let refused = ConvolutionReverb::from_matrix(input, output, response, swap(0))
            .map(|_| ())
            .unwrap_err();
        assert_eq!(
            refused,
            ResponseError::Refused(ResponseRefused::Channels {
                inputs: input.channels(),
                outputs: output.channels(),
                found_inputs: ChannelCount::MONO,
                found_outputs: ChannelCount::MONO,
            })
        );
    }
}

#[test]
fn a_new_response_is_faded_to_under_the_reverb() {
    let (node, controls) =
        ConvolutionReverb::new(ChannelMap::STEREO, mono_response(&[1.0]), swap(100)).unwrap();
    let script = vec![InputBlock::new(BLOCK, Source::Constant(1.0), Source::Silence); 5];
    let instance = Instance::new(node).with_tweak_at(2 * BLOCK as u64, move || {
        controls.response.set(mono_response(&[0.5])).unwrap();
    });
    let out = channel(&played(instance, SHAPE, &script), BLOCK, 2, 0);
    for (n, &y) in out.iter().enumerate() {
        let gain = (n as f64 + 1.0 - 2.0 * BLOCK as f64).clamp(0.0, 101.0) / 101.0;
        assert_near(y, 1.0 - 0.5 * gain, 1e-12, "the fade");
    }
}

#[test]
fn a_response_with_a_latency_is_refused() {
    let latent = ImpulseResponse::<f64>::new(
        &Planes::mono(&[1.0]),
        SampleRate::HZ_48000,
        cut(Head::Latent),
    )
    .unwrap();
    assert!(matches!(
        ConvolutionReverb::new(ChannelMap::STEREO, latent, swap(0)),
        Err(ResponseError::Refused(ResponseRefused::Latency { .. }))
    ));
    let response = matrix(1, 2, &[&[1.0], &[1.0]]);
    assert!(matches!(
        ConvolutionReverb::from_matrix(ChannelMap::MONO, ChannelMap::MONO, response, swap(0)),
        Err(ResponseError::Refused(ResponseRefused::Channels { .. }))
    ));
}

/// A response of one tap has no tail, and what is in the pre-delay still has to come out.
#[test]
fn a_reverb_is_not_idle_while_its_pre_delay_holds_sound() {
    let (node, controls) = reverb(&[1.0]);
    controls.pre_delay.store(Seconds::new(1_000.0 / RATE));
    let mut script = vec![InputBlock::new(BLOCK, Source::Impulse(0), Source::Silence)];
    script.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, Source::Silence);
        40
    ]);
    let rendered =
        render_honouring_idle(Instance::new(node), SHAPE, RenderConfig::default(), &script);
    let out: Vec<f64> = rendered.blocks.into_iter().flatten().collect();
    let left = channel(&out, BLOCK, 2, 0);
    assert_near(left[1_000], 1.0, 1e-9, "the impulse after the pre-delay");
    assert!(
        rendered.skipped > 10,
        "skipped in {} blocks",
        rendered.skipped
    );
}

/// A reverb of a response of 100 frames with every control moved off its default.
fn instance() -> Instance<f64> {
    let h = taps(100, &[(0, 0.5), (17, 0.3), (99, -0.2)]);
    let (node, controls) = reverb(&h);
    controls.pre_delay.store(Seconds::new(37.0 / RATE));
    controls.width.store(StereoWidth::new(1.5).unwrap());
    controls.wet.store(Db::new(-3.0));
    controls.dry.store(Db::new(-6.0));
    Instance::new(node)
}

#[test]
fn the_convolution_reverb_passes_the_checks() {
    let config = RenderConfig::default();
    writes_every_output_sample(instance, SHAPE, config).unwrap();
    non_finite_input_does_not_latch(instance, SHAPE, config).unwrap();
    process_does_not_allocate(instance, SHAPE, config).unwrap();
    silent_control_equals_knob(instance, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(instance, SHAPE, config).unwrap();
    first_call_equals_silence_before(instance, SHAPE, config, tutti_units::Frame::new(1_003))
        .unwrap();
    let script = sound_between_silences(BLOCK, 40);
    let summary = idle_is_honest(instance, SHAPE, config, &script).unwrap();
    assert!(
        summary.skipped > 40,
        "skipped in {} blocks",
        summary.skipped
    );
}

#[test]
fn every_write_to_the_convolution_reverb_wakes_it() {
    every_change_wakes(
        || {
            let h = taps(40, &[(0, 1.0), (39, 0.5)]);
            let (node, controls) =
                ConvolutionReverb::new(ChannelMap::STEREO, mono_response(&h), swap(200)).unwrap();
            let ConvolutionReverbControls {
                response,
                pre_delay,
                width,
                wet,
                dry,
            } = controls;
            let writes = vec![
                Change::new("pre_delay", move || pre_delay.store(Seconds::new(0.001))),
                Change::new("width", move || width.store(StereoWidth::MONO)),
                Change::new("wet", move || wet.store(Db::new(-12.0))),
                Change::new("dry", move || dry.store(Db::new(-12.0))),
                Change::new("response", move || {
                    response.set(mono_response(&[0.25, 0.0, 0.25])).unwrap();
                }),
            ];
            (Instance::new(node), writes)
        },
        SHAPE,
        1,
        RenderConfig::default(),
        Gap::new(300),
        0.0,
    )
    .unwrap();
}
