//! The comb filter: a delay of `D` frames in the response of an impulse and its gain in the
//! frequency response.
//!
//! A feedforward comb `y[n] = x[n] + g x[n - D]` answers an impulse at frames 0 and `D`, has the
//! gain `1 - g` at `rate / 2 D` and `1 + g` at `rate / D`. A feedback comb `z^-D / (1 - g z^-D)`
//! answers at `D`, `2 D`, `3 D` with `1`, `g`, `g^2`, and has the gain `1 / (1 - g)` at `rate / D`.

use crate::common::{
    Checks, assert_near, assert_widths_agree, at_rest, every_check_at_both_widths, gain_at,
    idle_reports_are_honest, idle_reports_are_honest_after, samples,
};
use core::num::NonZeroUsize;
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_contract::{Instance, Shape, Source, Step};
use tutti_nodes_filter::{Comb, CombControls, CombForm};
use tutti_units::{Bipolar, Normalized};

const DELAY: usize = 48;

fn shape(form: CombForm) -> Shape {
    Shape {
        signals: 1,
        controls: match form {
            CombForm::Feedback => 2,
            _ => 1,
        },
    }
}

const FORMS: [CombForm; 2] = [CombForm::Feedforward, CombForm::Feedback];

fn comb<F: Float>(
    map: ChannelMap,
    form: CombForm,
    delay: usize,
    gain: f64,
) -> (Comb<F>, CombControls) {
    Comb::new(
        map,
        form,
        NonZeroUsize::new(delay).unwrap(),
        Bipolar::new(gain).unwrap(),
    )
}

fn mono_comb(form: CombForm, gain: f64) -> Comb<f64> {
    comb(ChannelMap::MONO, form, DELAY, gain).0
}

fn moving<F: Float>(map: ChannelMap, form: CombForm) -> Instance<F> {
    moved_every(map, form, 1)
}

/// [`moving`] with its cells moved once every `every` blocks: a write wakes the node, so one written
/// before every block is never skipped.
fn moved_every<F: Float>(map: ChannelMap, form: CombForm, every: usize) -> Instance<F> {
    let (node, controls) = comb::<F>(map, form, 37, 0.4);
    Instance::new(node).with_tweak(move |block| {
        let block = block / every;
        controls
            .gain
            .store(Bipolar::new(0.1 * (block % 8) as f64).unwrap());
        if let Some(damping) = &controls.damping {
            damping.store(Normalized::new(0.1 * (block % 5) as f64).unwrap());
        }
    })
}

/// The output of `node` for an impulse at frame 0, over `frames` frames.
fn impulse_response(node: Comb<f64>, form: CombForm, frames: usize) -> Vec<f64> {
    let script = vec![Step::new(frames, Source::Impulse(0), Source::Silence)];
    samples(node, shape(form), &script)
}

#[test]
fn the_ports_are_the_signal_the_gain_input_and_for_a_feedback_comb_the_damping_input() {
    for form in FORMS {
        let (mut node, controls) = comb::<f32>(ChannelMap::STEREO, form, DELAY, 0.5);
        let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
        let inputs: Vec<_> = declaration.audio_inputs().iter().map(|(_, m)| *m).collect();
        let mut want = vec![ChannelMap::STEREO, ChannelMap::MONO];
        if form == CombForm::Feedback {
            want.push(ChannelMap::MONO);
        }
        assert_eq!(inputs, want, "{form:?}");
        assert_eq!(controls.damping.is_some(), form == CombForm::Feedback);
        let outputs: Vec<_> = declaration
            .audio_outputs()
            .iter()
            .map(|(_, m)| *m)
            .collect();
        assert_eq!(outputs, [ChannelMap::STEREO]);
        assert_eq!(shape(form).signals + shape(form).controls, inputs.len());
    }
}

#[test]
fn every_form_passes_the_checks_at_both_widths_mono_and_stereo() {
    for form in FORMS {
        // A feedback comb answers an impulse a delay later: the first response is at `D`, which
        // is the effect and not latency.
        let checks = Checks {
            impulse: form == CombForm::Feedforward,
        };
        every_check_at_both_widths(
            shape(form),
            checks,
            |map| moving::<f32>(map, form),
            |map| moving::<f64>(map, form),
        );
    }
}

#[test]
fn the_idle_reports_are_honest_for_every_form() {
    for form in FORMS {
        idle_reports_are_honest(
            || moved_every::<f32>(ChannelMap::STEREO, form, 5),
            shape(form),
            64,
        );
    }
}

#[test]
fn f32_and_f64_agree_for_every_form() {
    for form in FORMS {
        assert_widths_agree(
            || moving::<f32>(ChannelMap::STEREO, form),
            || moving::<f64>(ChannelMap::STEREO, form),
            shape(form),
            1e-5,
        );
    }
}

#[test]
fn a_feedforward_comb_answers_an_impulse_at_frame_zero_and_again_at_the_delay_with_its_gain() {
    let out = impulse_response(
        mono_comb(CombForm::Feedforward, 0.5),
        CombForm::Feedforward,
        3 * DELAY,
    );
    for (n, &y) in out.iter().enumerate() {
        let want = match n {
            0 => 1.0,
            DELAY => 0.5,
            _ => 0.0,
        };
        assert_eq!(y, want, "frame {n}");
    }
}

#[test]
fn a_feedback_comb_answers_an_impulse_at_each_multiple_of_the_delay_with_a_power_of_its_gain() {
    let out = impulse_response(
        mono_comb(CombForm::Feedback, 0.5),
        CombForm::Feedback,
        4 * DELAY,
    );
    for (n, &y) in out.iter().enumerate() {
        let want = match n {
            DELAY => 1.0,
            n if n == 2 * DELAY => 0.5,
            n if n == 3 * DELAY => 0.25,
            _ => 0.0,
        };
        assert_eq!(y, want, "frame {n}");
    }
}

#[test]
fn a_feedforward_comb_has_the_gain_one_minus_g_at_half_the_peak_frequency_and_one_plus_g_at_it() {
    // rate / D = 1 kHz at a delay of 48 frames.
    let gain_for = |hz| {
        gain_at(
            mono_comb(CombForm::Feedforward, 0.5),
            shape(CombForm::Feedforward),
            hz,
            &[],
        )
    };
    assert_near(gain_for(1_000.0), 1.5, 1e-6, "peak");
    assert_near(gain_for(500.0), 0.5, 1e-6, "notch");
}

#[test]
fn a_negative_feedforward_gain_swaps_the_peaks_and_the_notches() {
    let gain_for = |hz| {
        gain_at(
            mono_comb(CombForm::Feedforward, -0.5),
            shape(CombForm::Feedforward),
            hz,
            &[],
        )
    };
    assert_near(gain_for(1_000.0), 0.5, 1e-6, "notch");
    assert_near(gain_for(500.0), 1.5, 1e-6, "peak");
}

#[test]
fn a_feedback_comb_has_the_gain_one_over_one_minus_g_at_the_peak_frequency() {
    assert_near(
        gain_at(
            mono_comb(CombForm::Feedback, 0.5),
            shape(CombForm::Feedback),
            1_000.0,
            &[],
        ),
        2.0,
        1e-6,
        "peak",
    );
    assert_near(
        gain_at(
            mono_comb(CombForm::Feedback, 0.5),
            shape(CombForm::Feedback),
            500.0,
            &[],
        ),
        1.0 / 1.5,
        1e-6,
        "trough",
    );
}

#[test]
fn a_gain_beyond_the_range_of_the_form_reads_as_the_edge_of_it() {
    // A feedback loop stops at 0.99 and a feedforward comb at 1: a cell of 1 is 0.99 for a feedback comb.
    let (node, _) = comb::<f64>(ChannelMap::MONO, CombForm::Feedback, DELAY, 1.0);
    assert_near(
        gain_at(node, shape(CombForm::Feedback), 1_000.0, &[]),
        100.0,
        1e-3,
        "peak at the largest gain",
    );
}

#[test]
fn a_gain_control_input_adds_to_the_gain() {
    assert_near(
        gain_at(
            mono_comb(CombForm::Feedforward, 0.25),
            shape(CombForm::Feedforward),
            1_000.0,
            &[(0, Source::Constant(0.25))],
        ),
        1.5,
        1e-6,
        "peak",
    );
}

#[test]
fn damping_keeps_the_gain_at_dc() {
    // The loop's low-pass has gain 1 at DC, so a constant input comes to 1 / (1 - g) whatever
    // the damping.
    for damping in [0.0, 0.5, 0.9] {
        let (node, controls) = comb::<f64>(ChannelMap::MONO, CombForm::Feedback, DELAY, 0.5);
        controls
            .damping
            .unwrap()
            .store(Normalized::new(damping).unwrap());
        assert_near(
            at_rest(node, shape(CombForm::Feedback)),
            2.0,
            1e-6,
            &format!("damping {damping}"),
        );
    }
}

#[test]
fn damping_d_gives_the_first_echo_g_times_one_minus_d_and_the_next_frame_g_d_times_one_minus_d() {
    // The loop reads `s[n] = (1 - d) y[n] + d s[n - 1]` of the delayed signal: an impulse comes back
    // at `2 D` as `g (1 - d)` and at `2 D + 1` as `g d (1 - d)`.
    let (g, d) = (0.5, 0.5);
    let (node, controls) = comb::<f64>(ChannelMap::MONO, CombForm::Feedback, DELAY, g);
    controls.damping.unwrap().store(Normalized::new(d).unwrap());
    let out = impulse_response(node, CombForm::Feedback, 3 * DELAY);
    assert_near(out[DELAY], 1.0, 1e-12, "first echo");
    assert_near(out[2 * DELAY], g * (1.0 - d), 1e-12, "second echo");
    assert_near(out[2 * DELAY + 1], g * d * (1.0 - d), 1e-12, "its smear");
}

#[test]
fn a_damping_control_input_adds_to_the_damping() {
    let (g, d) = (0.5, 0.5);
    let node = mono_comb(CombForm::Feedback, g);
    let script = vec![
        Step::new(3 * DELAY, Source::Impulse(0), Source::Silence)
            .with_control(1, Source::Constant(d)),
    ];
    let out = samples(node, shape(CombForm::Feedback), &script);
    assert_near(out[2 * DELAY], g * (1.0 - d), 1e-12, "second echo");
    assert_near(out[2 * DELAY + 1], g * d * (1.0 - d), 1e-12, "its smear");
}

#[test]
fn a_feedforward_comb_reports_idle_once_the_delay_has_passed_after_the_sound() {
    use tutti_nodes_contract::render_honouring_idle;
    // A delay of 480 frames in blocks of 64, the impulse at the first frame: the line holds the
    // impulse until frame 480 has been read, so the runner is at rest in the first call that ends at
    // or after frame 481, the eighth (ending at 512), and the rest of the 30 calls are skipped. The
    // tail counts the 480 frames from the end of the loud block and would report one call later.
    let (node, _) = comb::<f64>(ChannelMap::MONO, CombForm::Feedforward, 480, 0.5);
    let mut steps = vec![Step::new(64, Source::Impulse(0), Source::Silence)];
    steps.extend(vec![Step::new(64, Source::Silence, Source::Silence); 29]);
    let rendered = render_honouring_idle(
        Instance::new(node),
        shape(CombForm::Feedforward),
        RenderConfig::default(),
        &steps,
    );
    assert_eq!(rendered.skipped, 30 - 8);
    // The echo at frame 480 is heard.
    assert_eq!(rendered.blocks[7][480 - 7 * 64], 0.5);
}

#[test]
fn a_feedback_comb_whose_loop_outlasts_the_silence_is_never_reported_as_idle() {
    use tutti_nodes_contract::render_honouring_idle;
    let (node, _) = comb::<f64>(ChannelMap::MONO, CombForm::Feedback, 4_800, 0.99);
    let mut steps = vec![Step::new(64, Source::Impulse(0), Source::Silence)];
    steps.extend(vec![Step::new(64, Source::Silence, Source::Silence); 99]);
    let rendered = render_honouring_idle(
        Instance::new(node),
        shape(CombForm::Feedback),
        RenderConfig::default(),
        &steps,
    );
    assert_eq!((rendered.skipped, rendered.reported), (0, 0));
}

#[test]
fn a_feedback_comb_reports_idle_only_once_its_echoes_are_120_db_down() {
    use tutti_nodes_contract::render_honouring_idle;
    // The echo `k` of an impulse is at frame `48 k` at `0.9^(k - 1)`: the 132nd is the last above
    // -120 dB, 1e-6, and the 66th the last above -60 dB.
    let g = 0.9_f64;
    let node = mono_comb(CombForm::Feedback, g);
    let mut steps = vec![Step::new(64, Source::Impulse(0), Source::Silence)];
    steps.extend(vec![Step::new(64, Source::Silence, Source::Silence); 199]);
    let rendered = render_honouring_idle(
        Instance::new(node),
        shape(CombForm::Feedback),
        RenderConfig::default(),
        &steps,
    );
    let out: Vec<f64> = rendered.blocks.concat();
    let mut echoes = 0;
    for k in 1.. {
        let echo = g.powi(k - 1);
        if echo < 1e-6 {
            break;
        }
        assert_near(out[k as usize * DELAY], echo, echo * 1e-9, "an echo");
        echoes = k;
    }
    assert_eq!(echoes, 132);
    assert!(rendered.skipped > 0, "it goes idle once they are under");
}

/// A feedback comb of 48 frames at the gain 0.9 whose damping is 1: the darkest loop, its pole at
/// the stable gain's 0.99.
fn cut_loop(form_gain: f64) -> (Comb<f64>, CombControls) {
    let (node, controls) = comb::<f64>(ChannelMap::MONO, CombForm::Feedback, DELAY, form_gain);
    if let Some(damping) = &controls.damping {
        damping.store(Normalized::MAX);
    }
    (node, controls)
}

/// The blocks of 64 frames a [`cut_loop`] of the gain 0.9 takes to ring out to -120 dB.
fn cut_ring() -> usize {
    use tutti_buffers::ChannelCount;
    use tutti_dsp_delay_line::Comb as Dsp;
    use tutti_dsp_section::OnePole;
    use tutti_units::{Db, Samples, Tail};
    let mut bare = Dsp::<f64>::new(
        ChannelCount::MONO,
        CombForm::Feedback,
        NonZeroUsize::new(DELAY).unwrap(),
        Bipolar::new(0.9).unwrap(),
        Samples::new(16),
    );
    // A damping of 1, which the dsp takes as its darkest pole.
    bare.retarget_damping(OnePole::from_coefficient(0.0));
    bare.jump_to_target();
    let Tail::Finite(ring) = bare.tail(Db::new(-120.0)) else {
        panic!("the darkest loop has a ring-out");
    };
    ring.get().div_ceil(64)
}

#[test]
fn a_feedback_comb_at_a_damping_of_1_reports_idle_after_its_ring_out() {
    use tutti_nodes_contract::render_honouring_idle;
    let ring = cut_ring();
    let (node, _) = cut_loop(0.9);
    let mut steps = vec![Step::new(64, Source::Impulse(0), Source::Silence)];
    steps.extend(vec![
        Step::new(64, Source::Silence, Source::Silence);
        ring + 50
    ]);
    let rendered = render_honouring_idle(
        Instance::new(node),
        shape(CombForm::Feedback),
        RenderConfig::default(),
        &steps,
    );
    assert!(
        (49..=51).contains(&rendered.skipped),
        "{} calls skipped after a ring of {ring} blocks",
        rendered.skipped
    );
}

#[test]
fn the_idle_reports_of_a_feedback_comb_at_a_damping_of_1_are_honest() {
    // Silences long enough to outlast the ring-out, and the gain written late in the second,
    // after the node has reported.
    let silent = cut_ring() + 60;
    idle_reports_are_honest_after(
        || {
            let (node, controls) = cut_loop(0.9);
            Instance::new(node).with_tweak(move |block| {
                if block == 2 * silent {
                    controls.gain.store(Bipolar::new(0.5).unwrap());
                }
            })
        },
        shape(CombForm::Feedback),
        64,
        silent,
    );
}
