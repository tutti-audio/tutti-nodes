//! The distance node: the checks every node passes, the delay, the inverse-distance gain, the air,
//! the Doppler shift, the tail and idle.

use crate::support::{
    assert_near, channel, checks_at_every_block, idle_script, played, rendered, script,
};
use tutti_buffers::{ChannelCount, ChannelMap, Float};
use tutti_dsp_spatial::{Distance as Dsp, DistanceDesign, ReferenceDistance};
use tutti_graph_contract::{
    Instance, Shape, Source, f32_agrees_with_f64, idle_is_honest, non_finite_input_does_not_latch,
    output_does_not_depend_on_the_cut, process_does_not_allocate, silent_control_equals_knob,
    writes_every_output_sample,
};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_contract::amplitude;
use tutti_nodes_spatial::{Distance, DistanceControls};
use tutti_units::{Db, Hz, Metres, SampleRate, Samples, Tail};

/// One signal input and the distance control input.
const SHAPE: Shape = Shape::new(1, 1);

/// The sample rate of `RenderConfig::default()`.
const RATE: f64 = 48_000.0;

fn metres(value: f64) -> Metres {
    Metres::new(value).unwrap()
}

/// A design for up to `max` metres whose distance reaches any aim in at most 1,400 frames.
fn design(max: f64) -> DistanceDesign {
    DistanceDesign {
        slew: 1.0,
        glide: Samples::new(16),
        ..DistanceDesign::new(metres(max))
    }
}

/// A distance of `design` over `map` at `metres_away` metres and its cell.
fn distance<F: Float>(
    map: ChannelMap,
    design: DistanceDesign,
    metres_away: f64,
) -> (Distance<F>, DistanceControls) {
    Distance::new(map, design, metres(metres_away))
}

/// A distance with air whose cell moves to a new distance before every block.
fn moving<F: Float>(map: ChannelMap) -> Instance<F> {
    let design = DistanceDesign {
        air_cutoff: Some(Hz::new(8_000.0)),
        ..design(10.0)
    };
    let (node, controls) = distance::<F>(map, design, 2.0);
    Instance::new(node).with_tweak(move |block| {
        controls
            .distance
            .store(metres([2.0, 0.0, 9.0, 4.5, 1.0, 10.0][block % 6]));
    })
}

/// Every check of the contract but the impulse's: the delay is the effect and declares no latency.
fn every_check_but_the_impulse<F: Float>(mut make: impl FnMut() -> Instance<F>) {
    let config = RenderConfig::default();
    writes_every_output_sample(&mut make, SHAPE, config).unwrap();
    non_finite_input_does_not_latch(&mut make, SHAPE, config).unwrap();
    silent_control_equals_knob(&mut make, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(&mut make, SHAPE, config).unwrap();
    process_does_not_allocate(&mut make, SHAPE, config).unwrap();
}

#[test]
fn the_distance_passes_the_checks_at_f32_mono() {
    every_check_but_the_impulse(|| moving::<f32>(ChannelMap::MONO));
}

#[test]
fn the_distance_passes_the_checks_at_f64_mono() {
    every_check_but_the_impulse(|| moving::<f64>(ChannelMap::MONO));
}

#[test]
fn the_distance_passes_the_checks_at_f32_stereo() {
    every_check_but_the_impulse(|| moving::<f32>(ChannelMap::STEREO));
}

#[test]
fn the_distance_passes_the_checks_at_f64_stereo() {
    every_check_but_the_impulse(|| moving::<f64>(ChannelMap::STEREO));
}

#[test]
fn the_checks_hold_in_blocks_of_one_frame_and_at_the_largest_block() {
    checks_at_every_block(|| moving::<f32>(ChannelMap::STEREO), SHAPE);
}

#[test]
fn the_two_widths_play_the_same_stream() {
    f32_agrees_with_f64(
        || moving::<f32>(ChannelMap::STEREO),
        || moving::<f64>(ChannelMap::STEREO),
        SHAPE,
        RenderConfig::default(),
        None,
        1e-4,
    )
    .unwrap();
}

#[test]
fn the_ports_are_the_signal_then_the_distance_input_then_the_output() {
    let (mut node, _) = distance::<f32>(ChannelMap::STEREO, design(10.0), 1.0);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let inputs: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(inputs, [ChannelMap::STEREO, ChannelMap::MONO]);
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [ChannelMap::STEREO]);
    assert_eq!(declaration.latency().get().get(), 0);
}

/// An f64 mono distance with `design` at `metres_away` metres over `blocks` blocks of 256 frames of `signal`.
fn mono(design: DistanceDesign, metres_away: f64, signal: Source, blocks: usize) -> Vec<f64> {
    let (node, _) = distance::<f64>(ChannelMap::MONO, design, metres_away);
    played(
        Instance::new(node),
        SHAPE,
        &script(blocks, 256, signal, Source::Silence),
    )
}

#[test]
fn an_impulse_at_3_43_m_arrives_480_frames_later_at_one_over_3_43() {
    let out = mono(design(50.0), 3.43, Source::Impulse(37), 8);
    assert_near(out[37 + 480], 1.0 / 3.43, 1e-9, "the impulse");
    for (n, y) in out.iter().enumerate() {
        if n != 37 + 480 {
            assert!(y.abs() < 1e-9, "{y} at frame {n}");
        }
    }
}

#[test]
fn the_level_is_the_reference_over_the_distance_and_never_more_than_one() {
    // The delay of the farthest distance here is 561 frames; the constant arrives after it.
    for (at, want) in [
        (0.0, 1.0),
        (0.5, 1.0),
        (1.0, 1.0),
        (2.0, 0.5),
        (4.0, 0.25),
        (10.0, 0.1),
    ] {
        let out = mono(design(10.0), at, Source::Constant(1.0), 12);
        assert_near(out[3_000], want, 1e-12, &format!("{at} m"));
    }
}

#[test]
fn doubling_the_distance_beyond_the_reference_is_6_db_down() {
    let one = mono(design(10.0), 2.0, Source::Constant(1.0), 12)[3_000];
    let two = mono(design(10.0), 4.0, Source::Constant(1.0), 12)[3_000];
    assert_near(20.0 * (two / one).log10(), -6.02, 0.01, "decibels");
}

#[test]
fn a_reference_of_100_m_passes_a_source_at_10_m_at_full_level_and_one_at_200_m_at_half() {
    let design = DistanceDesign {
        reference: ReferenceDistance::new(100.0).unwrap(),
        ..design(200.0)
    };
    // 200 m is 27,989 frames of delay.
    let out = mono(design, 10.0, Source::Constant(1.0), 200);
    assert_near(out[40_000], 1.0, 1e-12, "10 m inside a reference of 100 m");
    let out = mono(design, 200.0, Source::Constant(1.0), 200);
    assert_near(out[40_000], 0.5, 1e-12, "200 m");
}

/// The gain of the one-pole low-pass of cutoff `fc` at `f` hertz at the rate of the tests, from its
/// pole `a = exp(-2 pi fc / fs)`: `(1 - a) / |1 - a e^(-j w)|`.
fn one_pole_gain(fc: f64, f: f64) -> f64 {
    let a = (-std::f64::consts::TAU * fc / RATE).exp();
    let w = std::f64::consts::TAU * f / RATE;
    (1.0 - a) / (1.0 - 2.0 * a * w.cos() + a * a).sqrt()
}

/// The amplitude of a sine of 3 kHz (1/16 cycle per frame) after a distance of `metres_away` metres under
/// `design`, measured over the last 1,600 frames of 40 blocks.
fn sine_at(design: DistanceDesign, metres_away: f64) -> f64 {
    amplitude(
        &mono(design, metres_away, Source::Sine(1.0 / 16.0), 40),
        1.0 / 16.0,
        1_600,
    )
}

#[test]
fn the_air_has_unit_gain_at_dc_and_a_cutoff_that_falls_with_the_distance() {
    // A cutoff of 13,720 Hz at the reference of 1 m is 4 kHz at 3.43 m and 2 kHz at 6.86 m, whose
    // delays are whole frames (480 and 960) so the read adds no loss of its own. The constant is
    // attenuated by the distance's gain alone; a sine of 3 kHz by that and by the one-pole's gain
    // at the cutoff.
    let design = DistanceDesign {
        air_cutoff: Some(Hz::new(13_720.0)),
        ..design(10.0)
    };
    for (at, cutoff) in [(3.43, 4_000.0), (6.86, 2_000.0)] {
        let level = 1.0 / at;
        let dc = mono(design, at, Source::Constant(1.0), 40);
        assert_near(dc[9_000], level, 1e-9, &format!("{at} m at DC"));
        assert_near(
            sine_at(design, at),
            level * one_pole_gain(cutoff, 3_000.0),
            1e-6,
            &format!("{at} m at 3 kHz"),
        );
    }
}

#[test]
fn a_source_inside_the_reference_has_the_air_of_the_reference() {
    // 3.43 m inside a reference of 10 m: full level, and the cutoff of the reference, 4 kHz.
    let design = DistanceDesign {
        air_cutoff: Some(Hz::new(4_000.0)),
        reference: ReferenceDistance::new(10.0).unwrap(),
        ..design(10.0)
    };
    assert_near(
        sine_at(design, 3.43),
        one_pole_gain(4_000.0, 3_000.0),
        1e-6,
        "3.43 m at 3 kHz",
    );
}

#[test]
fn a_cutoff_beyond_nyquist_is_limited_to_it() {
    // 100 kHz over 3.43 m is 29 kHz, above the 24 kHz that is half the rate.
    let design = DistanceDesign {
        air_cutoff: Some(Hz::new(100_000.0)),
        ..design(10.0)
    };
    assert_near(
        sine_at(design, 3.43),
        one_pole_gain(RATE / 2.0, 3_000.0) / 3.43,
        1e-6,
        "a cutoff of Nyquist",
    );
}

#[test]
fn a_receding_source_plays_flat_by_the_speed_over_the_speed_of_sound() {
    // From 10 m to 20 m in 24,000 frames (a glide of half a second) is 20 m/s of path: a sine of
    // 1 kHz comes out at 1 kHz (1 - 20 / 343), and the reference of 100 m keeps the level at 1.
    let design = DistanceDesign {
        reference: ReferenceDistance::new(100.0).unwrap(),
        glide: Samples::new(24_000),
        ..DistanceDesign::new(metres(200.0))
    };
    let (node, controls) = distance::<f64>(ChannelMap::MONO, design, 10.0);
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 0 {
            controls.distance.store(metres(20.0));
        }
    });
    let out = played(
        instance,
        SHAPE,
        &script(120, 512, Source::Sine(1_000.0 / RATE), Source::Silence),
    );
    // Frames 6,000 to 18,000 are in the middle of the move; 12,000 frames of 1 kHz are 250 cycles.
    let heard = 1_000.0 * (1.0 - 20.0 / 343.0);
    let window = &out[6_000..18_000];
    let amplitude_of = |f: f64| amplitude(window, f / RATE, 12_000);
    assert!(
        amplitude_of(heard) > 0.95,
        "no tone at {heard} Hz: {}",
        amplitude_of(heard)
    );
    assert!(
        amplitude_of(1_000.0) < 0.5,
        "the tone stayed at 1 kHz: {}",
        amplitude_of(1_000.0)
    );
}

#[test]
fn each_channel_has_its_own_line() {
    let (node, _) = distance::<f64>(ChannelMap::STEREO, design(50.0), 3.43);
    let out = played(
        Instance::new(node),
        SHAPE,
        &script(8, 256, Source::ImpulseOn(1, 37), Source::Silence),
    );
    let (left, right) = (channel(&out, 256, 2, 0), channel(&out, 256, 2, 1));
    assert!(left.iter().all(|&x| x == 0.0), "the left channel is silent");
    assert_near(right[37 + 480], 1.0 / 3.43, 1e-9, "the right channel");
}

#[test]
fn a_control_input_adds_metres_to_the_distance() {
    // The cell at 1 m and the input at +1 m: 2 m, half the level.
    let (node, _) = distance::<f64>(ChannelMap::MONO, design(10.0), 1.0);
    let out = played(
        Instance::new(node),
        SHAPE,
        &script(12, 256, Source::Constant(1.0), Source::Constant(1.0)),
    );
    assert_near(out[3_000], 0.5, 1e-12, "2 m");
}

#[test]
fn a_distance_past_the_farthest_is_heard_at_the_farthest() {
    let (node, controls) = distance::<f64>(ChannelMap::MONO, design(10.0), 1.0);
    controls.distance.store(metres(500.0));
    let out = played(
        Instance::new(node),
        SHAPE,
        &script(12, 256, Source::Constant(1.0), Source::Silence),
    );
    assert_near(out[3_000], 0.1, 1e-12, "10 m");
}

#[test]
fn a_nan_in_the_signal_is_passed_on_and_not_kept() {
    let (node, _) = distance::<f64>(ChannelMap::MONO, design(10.0), 0.0);
    let mut steps = script(1, 64, Source::Constant(f64::NAN), Source::Silence);
    steps.extend(script(4, 64, Source::Constant(0.5), Source::Silence));
    let out = played(Instance::new(node), SHAPE, &steps);
    assert!(out[..64].iter().all(|x| x.is_nan()));
    assert!(out[128..].iter().all(|x| x.is_finite()));
}

#[test]
fn a_design_the_dsp_refuses_is_refused_by_prepare() {
    let slow = DistanceDesign {
        slew: 0.0,
        ..design(10.0)
    };
    let (mut node, _) = distance::<f32>(ChannelMap::MONO, slow, 1.0);
    assert!(prepare_alone(&mut node, &RenderConfig::default()).is_err());
    let far = DistanceDesign::new(metres(1.0e9));
    let (mut node, _) = distance::<f32>(ChannelMap::MONO, far, 1.0);
    assert!(prepare_alone(&mut node, &RenderConfig::default()).is_err());
}

/// A distance with air whose cell is written during each stretch of silence of `idle_script`, early
/// enough for the move to arrive before the stretch ends.
fn written_in_the_silence<F: Float>() -> Instance<F> {
    let design = DistanceDesign {
        air_cutoff: Some(Hz::new(8_000.0)),
        ..design(10.0)
    };
    let (node, controls) = distance::<F>(ChannelMap::STEREO, design, 2.0);
    Instance::new(node).with_tweak(move |block| match block {
        10 => controls.distance.store(metres(6.0)),
        80 => controls.distance.store(metres(1.0)),
        150 => controls.distance.store(metres(9.0)),
        _ => {}
    })
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them() {
    let config = RenderConfig::default();
    for block in [64, 100] {
        let summary = idle_is_honest(
            written_in_the_silence::<f32>,
            SHAPE,
            config,
            &idle_script(block),
        )
        .unwrap();
        assert!(summary.skipped > 20, "skipped {} blocks", summary.skipped);
        let summary = idle_is_honest(
            written_in_the_silence::<f64>,
            SHAPE,
            config,
            &idle_script(block),
        )
        .unwrap();
        assert!(summary.skipped > 20, "skipped {} blocks", summary.skipped);
    }
}

#[test]
fn a_distance_reports_idle_once_the_delay_and_the_read_have_rung_out() {
    // 3.43 m is 480 frames of delay and 2 of read: a tail of 482 frames, the eighth block of 64
    // that is silent is the first to end past it.
    let (node, _) = distance::<f64>(ChannelMap::MONO, design(50.0), 3.43);
    let mut steps = script(2, 64, Source::Noise(0.5), Source::Silence);
    steps.extend(script(20, 64, Source::Silence, Source::Silence));
    let seen = rendered(Instance::new(node), SHAPE, &steps);
    assert_eq!((seen.reported, seen.skipped), (1, 12));
}

#[test]
fn the_tail_with_air_is_the_dsps_tail_to_the_floor() {
    // The delay and the read are exact frames; the air's ring-out is counted to 120 dB down and
    // added, not the whole tail taken twice.
    let air = DistanceDesign {
        air_cutoff: Some(Hz::new(1_000.0)),
        ..design(50.0)
    };
    for design in [air, design(50.0)] {
        let mut dsp = Dsp::<f64>::new(ChannelCount::MONO, SampleRate::HZ_48000, &design).unwrap();
        dsp.retarget(metres(3.43));
        dsp.jump_to_target();
        let Tail::Finite(tail) = dsp.tail(Db::new(-120.0)) else {
            panic!("the tail is not finite");
        };
        let (node, _) = distance::<f64>(ChannelMap::MONO, design, 3.43);
        let mut steps = script(2, 64, Source::Noise(0.5), Source::Silence);
        steps.extend(script(60, 64, Source::Silence, Source::Silence));
        let skipped = rendered(Instance::new(node), SHAPE, &steps).skipped;
        let want = 60 - tail.get().div_ceil(64);
        assert!(
            (want - 1..=want + 1).contains(&skipped),
            "{skipped} blocks skipped, want {want}"
        );
    }
}

#[test]
fn a_distance_is_idle_once_the_tail_of_the_move_that_was_made_has_run() {
    // The farthest distance is 3.43 m and the slew 0.5. A move from 0 to 0.343 m, 48 frames of
    // delay, takes 96: written before block 2 (frame 128, a grid point) it is still moving when the
    // tail of 50 frames is over at the end of block 2, which reports, and blocks 3 to 31 are
    // skipped.
    let design = DistanceDesign {
        slew: 0.5,
        ..design(3.43)
    };
    let (node, controls) = distance::<f64>(ChannelMap::MONO, design, 0.0);
    let mut steps = script(2, 64, Source::Noise(0.5), Source::Silence);
    steps.extend(script(30, 64, Source::Silence, Source::Silence));
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 2 {
            controls.distance.store(metres(0.343));
        }
    });
    let seen = rendered(instance, SHAPE, &steps);
    assert_eq!((seen.reported, seen.skipped), (1, 29));
}

#[test]
fn a_distance_never_reports_idle_while_its_input_or_control_input_has_sound() {
    for (signal, control) in [
        (Source::Noise(0.5), Source::Silence),
        (Source::Silence, Source::Noise(0.1)),
    ] {
        let (node, _) = distance::<f64>(ChannelMap::MONO, design(10.0), 3.0);
        let seen = rendered(Instance::new(node), SHAPE, &script(60, 64, signal, control));
        assert_eq!((seen.reported, seen.skipped), (0, 0));
    }
}

#[test]
fn a_woken_distance_waits_for_its_tail_and_not_for_its_arrival() {
    // The farthest distance is 3.43 m, 480 frames of delay, and a slew of 0.5 gives 960 frames to
    // arrive. The cell is written before block 2 (frame 128, a grid point) and the tail of 482
    // frames is over after block 9, while the distance is still moving: block 9 reports and
    // blocks 10 to 31 are skipped.
    let design = DistanceDesign {
        slew: 0.5,
        ..design(3.43)
    };
    let (node, controls) = distance::<f64>(ChannelMap::MONO, design, 0.0);
    let mut steps = script(2, 64, Source::Noise(0.5), Source::Silence);
    steps.extend(script(30, 64, Source::Silence, Source::Silence));
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 2 {
            controls.distance.store(metres(3.43));
        }
    });
    let seen = rendered(instance, SHAPE, &steps);
    assert_eq!((seen.reported, seen.skipped), (1, 22));
}

#[test]
fn the_delayed_sound_is_heard_through_blocks_whose_input_is_marked_silent() {
    // The impulse is in block 0; blocks 1 to 11 are silent and marked so, as the renderer marks an
    // input of zeros, and the echo of 3.43 m is at frame 517, in block 8.
    let (node, _) = distance::<f64>(ChannelMap::MONO, design(50.0), 3.43);
    let mut steps = script(1, 64, Source::Impulse(37), Source::Silence);
    steps.extend(script(11, 64, Source::Silence, Source::Silence));
    let seen = rendered(Instance::new(node), SHAPE, &steps);
    assert_near(seen.blocks[8][517 - 512], 1.0 / 3.43, 1e-9, "the echo");
}
