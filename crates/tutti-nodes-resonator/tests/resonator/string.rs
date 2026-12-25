//! The pick comb, the strings and the clarinet: the frame a pulse comes back at, the level it has
//! then and the pitch each sounds.

use crate::support::{
    RATE, assert_frames, assert_pitch, blocks, bowed_wide, cents, driven, impulse, partial, ring,
};
use tutti_dsp_waveguide as dsp;
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_contract::{
    Instance, Shape, Source, Step, assert_same_bits, idle_is_honest, render_honouring_idle,
};
use tutti_nodes_resonator::{
    BowedLoss, BowedString, Clarinet, DecayStretch, GuitarStrings, HighestPitch, LowestPitch,
    MAX_DECAY, OversamplingFactor, PickComb, PluckedString, StringLoss, WaveguideString,
};
use tutti_param::Param;
use tutti_units::{Amplitude, Bipolar, Hz, Normalized, SampleRate, Samples, Seconds};

fn unit(x: f64) -> Normalized {
    Normalized::new(x).unwrap()
}

#[test]
fn a_pick_comb_takes_away_the_pulse_a_positions_share_of_the_period_later() {
    // A period of 100 frames at 480 Hz; a fifth of it is 20.
    let pick = |position, hz| PickComb::<f64>::new(unit(position), Hz::new(hz)).0;
    let comb = |m: usize| move |n: usize| f64::from(n == 10) - f64::from(n == 10 + m);
    let out = ring(Instance::new(pick(0.2, 480.0)), 2, &impulse(256, 10));
    assert_frames(&out, 0.0, "a fifth", comb(20));
    // An octave up on the input halves the period.
    let script = driven(impulse(256, 10), 0, Source::Constant(1.0));
    let out = ring(Instance::new(pick(0.2, 480.0)), 2, &script);
    assert_frames(&out, 0.0, "an octave up", comb(10));
    let script = driven(impulse(256, 10), 1, Source::Constant(0.3));
    let out = ring(Instance::new(pick(0.2, 480.0)), 2, &script);
    assert_frames(&out, 0.0, "the position input", comb(50));
}

#[test]
fn a_string_with_no_loss_filter_returns_the_pulse_each_period_at_its_decay_gain() {
    // A period of exactly 100 frames; 60 dB in 0.25 s is 0.5 dB a period.
    let (node, _) = PluckedString::<f64>::new(Hz::new(480.0), Seconds::new(0.25));
    let average = StringLoss::Average(DecayStretch::new(0.0).unwrap());
    let node = node.with_loss(average);
    let out = ring(Instance::new(node), 2, &impulse(1_024, 100));
    let gain = 10f64.powf(-3.0 * 100.0 / (0.25 * RATE));
    assert_frames(&out, 1e-12, "the echoes", |n| match n.checked_sub(100) {
        Some(k) if k % 100 == 0 => gain.powi((k / 100) as i32),
        _ => 0.0,
    });
}

/// A burst of noise of 200 frames, then silence.
fn burst(frames: usize) -> Vec<Step> {
    let mut script = blocks(192, Source::Noise(0.5));
    script.extend(blocks(frames, Source::Silence));
    script
}

#[test]
fn a_plucked_string_sounds_the_pitch_of_its_loop() {
    for hz in [110.0, 440.0, 1_000.0] {
        let (node, _) = PluckedString::<f64>::new(Hz::new(hz), Seconds::new(2.0));
        let out = ring(Instance::new(node), 2, &burst(24_000));
        assert_pitch(&out[4_800..], hz, 0.002, "the cell");
    }
    let (node, controls) = PluckedString::<f64>::new(Hz::new(440.0), Seconds::new(2.0));
    controls.frequency.store(Hz::new(330.0));
    // Half an octave up is no harmonic of the pitch below it.
    let script = driven(burst(24_000), 0, Source::Constant(0.5));
    let out = ring(Instance::new(node), 2, &script);
    let half = 330.0 * std::f64::consts::SQRT_2;
    assert_pitch(
        &out[4_800..],
        half,
        0.002,
        "written and driven half an octave up",
    );
}

#[test]
fn a_string_of_no_decay_time_passes_the_pulse_and_does_not_ring() {
    let (node, controls) = PluckedString::<f64>::new(Hz::new(480.0), Seconds::new(1.0));
    controls.decay.store(Seconds::ZERO);
    let out = ring(Instance::new(node), 2, &impulse(1_024, 100));
    assert_frames(&out, 0.0, "the pulse alone", |n| f64::from(n == 100));
}

/// Every control input of a node adds to its cell: the cell at `base + offset` and the input at
/// `offset` over the cell at `base` give the same bits, struck after the pitch has arrived.
fn assert_input_adds(
    controls: usize,
    index: usize,
    offset: f64,
    written: impl FnOnce() -> Instance<f64>,
    driven_from: impl Fn() -> Instance<f64>,
) {
    let script = impulse(2_048, 512);
    assert_adds(script, controls, index, offset, written, driven_from);
}

/// [`assert_input_adds`] over a script of the signal.
fn assert_adds(
    script: Vec<Step>,
    controls: usize,
    index: usize,
    offset: f64,
    written: impl FnOnce() -> Instance<f64>,
    driven_from: impl Fn() -> Instance<f64>,
) {
    let plain = ring(driven_from(), controls, &script);
    let cell = ring(written(), controls, &script);
    let input = ring(
        driven_from(),
        controls,
        &driven(script, index, Source::Constant(offset)),
    );
    assert!(cell != plain, "control {index}: the write is not heard");
    assert_same_bits(&input, &cell, &format!("control input {index}"));
}

#[test]
fn each_control_input_of_a_waveguide_string_adds_to_its_cell() {
    let make = |decay: f64, excitation: f64, pickup: f64| {
        let (node, controls) = WaveguideString::<f64>::new(Hz::new(240.0), Seconds::new(decay));
        controls.excitation.store(unit(excitation));
        controls.pickup.store(unit(pickup));
        Instance::new(node)
    };
    let base = || make(0.5, 0.25, 0.5);
    assert_input_adds(4, 1, 0.5, || make(1.0, 0.25, 0.5), base);
    assert_input_adds(4, 2, 0.125, || make(0.5, 0.375, 0.5), base);
    assert_input_adds(4, 3, 0.25, || make(0.5, 0.25, 0.75), base);
    let muted = |high: f64| {
        let (node, _) = WaveguideString::<f64>::new(Hz::new(240.0), Seconds::new(1.0));
        Instance::new(node.with_high_decay(Seconds::new(high)).0)
    };
    assert_input_adds(5, 4, 0.25, || muted(0.5), || muted(0.25));
}

#[test]
fn a_string_given_the_upper_time_of_a_guitar_string_is_that_string() {
    let (note, decay) = (Hz::new(196.0), Seconds::new(3.0));
    let rate = SampleRate::new(RATE).unwrap();
    let own = GuitarStrings::Bronze.upper_point(note, decay, rate).time;
    let bronze = StringLoss::Guitar(GuitarStrings::Bronze);
    let script = || burst(4_800);
    let assert_near = |got: &[f64], want: &[f64], what: &str| {
        assert_frames(got, 1e-9, what, |n| want[n]);
    };

    let pluck = || PluckedString::<f64>::new(note, decay).0;
    let want = ring(Instance::new(pluck().with_loss(bronze)), 2, &script());
    let nylon = ring(Instance::new(pluck()), 2, &script());
    assert!(want != nylon, "the loss asked for is not heard");
    let (node, _) = pluck().with_high_decay(own);
    assert_near(&ring(Instance::new(node), 3, &script()), &want, "plucked");

    let waveguide = || WaveguideString::<f64>::new(note, decay).0;
    let want = ring(Instance::new(waveguide().with_loss(bronze)), 4, &script());
    let (node, _) = waveguide().with_high_decay(own);
    assert_near(&ring(Instance::new(node), 5, &script()), &want, "waveguide");
}

#[test]
fn a_high_decay_cell_is_heard_whichever_way_round_the_loss_was_asked_for() {
    let (note, decay) = (Hz::new(196.0), Seconds::new(3.0));
    let average = StringLoss::Average(DecayStretch::AVERAGE);
    let time = Seconds::new(0.1);
    let script = || burst(4_800);

    let pluck = || PluckedString::<f64>::new(note, decay).0;
    let out = |node, controls| ring(Instance::new(node), controls, &script());
    let high = |node| out(node, 3);
    let alone = high(pluck().with_high_decay(time).0);
    assert_same_bits(
        &high(pluck().with_loss(average).with_high_decay(time).0),
        &alone,
        "before",
    );
    assert_same_bits(
        &high(pluck().with_high_decay(time).0.with_loss(average)),
        &alone,
        "after",
    );
    assert!(alone != out(pluck(), 2), "the high decay is not heard");

    let waveguide = || WaveguideString::<f64>::new(note, decay).0;
    let out = |node, controls| ring(Instance::new(node), controls, &script());
    let high = |node| out(node, 5);
    let alone = high(waveguide().with_high_decay(time).0);
    assert_same_bits(
        &high(waveguide().with_loss(average).with_high_decay(time).0),
        &alone,
        "before",
    );
    assert_same_bits(
        &high(waveguide().with_high_decay(time).0.with_loss(average)),
        &alone,
        "after",
    );
    assert!(alone != out(waveguide(), 4), "the high decay is not heard");
}

#[test]
fn a_waveguide_pulse_reaches_the_pickup_after_the_length_between_them() {
    // A round trip of 200 frames, so the string is 100 long: from a quarter to three quarters of
    // it is 50.
    let (node, controls) = WaveguideString::<f64>::new(Hz::new(240.0), Seconds::new(1.0));
    controls.excitation.store(unit(0.25));
    controls.pickup.store(unit(0.75));
    let out = ring(Instance::new(node), 4, &impulse(1_024, 512));
    let arrival = out.iter().position(|y| y.abs() > 0.1).expect("no arrival");
    assert!(
        (560..=564).contains(&arrival),
        "arrived at frame {arrival}, not 50 after 512"
    );
}

#[test]
fn a_waveguide_string_sounds_the_pitch_of_its_length() {
    for hz in [98.0, 440.0] {
        let (node, _) = WaveguideString::<f64>::new(Hz::new(hz), Seconds::new(2.0));
        let out = ring(Instance::new(node), 4, &burst(24_000));
        assert_pitch(&out[4_800..], hz, 0.002, "the cell");
    }
    let (node, _) = WaveguideString::<f64>::new(Hz::new(220.0), Seconds::new(2.0));
    let script = driven(burst(24_000), 0, Source::Constant(0.5));
    let out = ring(Instance::new(node), 4, &script);
    let half = 220.0 * std::f64::consts::SQRT_2;
    assert_pitch(&out[4_800..], half, 0.002, "driven half an octave up");
}

fn play_bowed(script: Vec<Step>, force: f64) -> Vec<f64> {
    let (node, controls) = bowed_wide::<f64>(220.0);
    controls.force.store(unit(force));
    ring(Instance::new(node), 5, &script)
}

#[test]
fn a_bowed_string_sounds_its_pitch_for_as_long_as_it_is_bowed() {
    let out = play_bowed(blocks(48_000, Source::Constant(0.2)), 0.9);
    let late = &out[36_000..];
    assert_pitch(late, 220.0, 0.01, "bowed");
    assert!(
        late.iter().any(|y| y.abs() > 0.05),
        "the bow does not sustain the string"
    );
    let off = play_bowed(blocks(4_800, Source::Constant(0.2)), 0.0);
    assert_frames(&off, 0.0, "the bow off the string", |_| 0.0);
}

#[test]
fn a_bows_force_input_adds_to_its_cell_at_every_frame() {
    let script = || blocks(4_800, Source::Constant(0.2));
    let driven = play_bowed(driven(script(), 3, Source::Constant(0.5)), 0.0);
    assert_same_bits(
        &driven,
        &play_bowed(script(), 0.5),
        "force 0 and 0.5 on the input",
    );
    // The input alone moves at the frame it moves, not at the grid's next point.
    let step = play_bowed(
        crate::support::driven(script(), 3, Source::Step(1_000)),
        0.0,
    );
    let first = step.iter().position(|&y| y != 0.0).expect("no sound");
    assert!(
        (1_000..1_200).contains(&first),
        "first sound at frame {first}"
    );
    assert!(step[..1_000].iter().all(|&y| y == 0.0));
}

/// The shape of a bowed string: the velocity and five control inputs.
const BOWED: Shape = Shape {
    signals: 1,
    controls: 5,
};

fn highest(hz: f64) -> HighestPitch {
    HighestPitch::new(Hz::new(hz)).expect("a pitch")
}

/// The declared latency of `node` at the default configuration.
fn latency(mut node: BowedString<f64>) -> usize {
    let (declaration, _) =
        prepare_alone(&mut node, &RenderConfig::default()).expect("the node prepares");
    declaration.latency().get().get()
}

/// The centre of the energy of what a bowed string makes of an impulse of velocity, less the
/// frames the wave takes from the bow to the bridge. The bow is at the end of the string by the
/// bridge, one frame of the loop from it, and presses lightly, so what it reflects back is all but
/// nothing; the other wave comes back from the nut long after. So the centre is the latency. It is none for a range that takes no
/// oversampling, and more than none for a range that takes a factor of 2 or 4 and for a factor of
/// 8 set on the node.
#[test]
fn a_bowed_strings_latency_is_the_delay_of_an_impulse() {
    // The highest pitch, the factor set on the node, and whether it is delayed.
    let cases = [
        (1_000.0, None, false),
        (3_500.0, None, true),
        (6_000.0, None, true),
        (6_000.0, Some(None), false),
        (1_000.0, Some(Some(OversamplingFactor::X8)), true),
    ];
    for (top, factor, delayed) in cases {
        const AT: usize = 37;
        let make = || {
            let (mut node, controls) =
                BowedString::<f64>::new(Hz::new(50.0), LowestPitch::DEFAULT, highest(top));
            if let Some(factor) = factor {
                node = node.with_oversampling(factor);
            }
            controls.bow.store(unit(1.0));
            controls.force.store(unit(0.01));
            controls.capture.store(Amplitude::clamped(1_000.0));
            (node, controls)
        };
        let latency = latency(make().0);
        assert_eq!(latency > 0, delayed, "{top} Hz, {factor:?}");
        let frames = AT + 2 * latency + 128;
        let out = ring(
            Instance::new(make().0),
            5,
            &blocks(frames, Source::Impulse(AT as u64)),
        );
        let energy: f64 = out.iter().map(|v| v * v).sum();
        let centre = out
            .iter()
            .enumerate()
            .map(|(n, v)| n as f64 * v * v)
            .sum::<f64>()
            / energy;
        // The one frame of the loop to the bridge.
        let travel = 1.0 / factor_of(top, factor) as f64;
        let off = centre - (AT + latency) as f64 - travel;
        assert!(off.abs() < 0.5, "{top} Hz, {factor:?}: {off} frames off");
    }
}

/// The factor the string's loop runs at for a highest of `top` with `factor` set on the node.
fn factor_of(top: f64, factor: Option<Option<OversamplingFactor>>) -> usize {
    let rate = RenderConfig::default().sample_rate();
    let factor = factor.unwrap_or_else(|| {
        dsp::BowedString::<f64>::new(LowestPitch::DEFAULT, highest(top), rate).oversampling()
    });
    factor.map_or(1, OversamplingFactor::get)
}

/// A violin's range, G3 to 3.5 kHz, at its top note: within 2.8 cents, bowed as the dsp's table is
/// measured.
#[test]
fn a_violins_range_sounds_3500_hz_to_2_8_cents() {
    let lowest = LowestPitch::new(Hz::new(196.0)).expect("a pitch");
    let (node, controls) = BowedString::<f64>::new(Hz::new(3_500.0), lowest, highest(3_500.0));
    controls.bow.store(unit(0.9));
    controls.force.store(unit(0.9));
    controls.capture.store(Amplitude::clamped(0.5));
    let out = ring(
        Instance::new(node),
        5,
        &blocks(32_768, Source::Constant(0.2)),
    );
    // 4096 frames: a bin is 12 Hz, wider than the steps of the search.
    let (got, amplitude) = partial(&out[24_000..28_096], 3_500.0);
    assert!(amplitude > 0.01, "no tone: {amplitude}");
    let off = cents(got, 3_500.0);
    assert!(off.abs() < 2.8, "{got} Hz, {off} cents off");
}

#[test]
fn a_pitch_above_a_bowed_strings_highest_sounds_the_highest() {
    let at = |hz: f64| {
        let (node, _) =
            BowedString::<f64>::new(Hz::new(hz), LowestPitch::DEFAULT, highest(1_000.0));
        ring(
            Instance::new(node),
            5,
            &blocks(4_800, Source::Constant(0.2)),
        )
    };
    assert_same_bits(&at(1_500.0), &at(1_000.0), "1500 Hz and the highest, 1 kHz");
}

/// A string that barely rings, oversampled: the renderer may skip it only once the latency has
/// passed after its ring too, so honouring its report changes no bit.
#[test]
fn an_oversampled_bowed_string_is_idle_only_after_its_latency_too() {
    let mut script = blocks(64, Source::Constant(0.2));
    script.extend((0..64).map(|_| Step::new(8, Source::Silence, Source::Silence)));
    let report = idle_is_honest(
        || {
            let (node, controls) = bowed_wide::<f64>(4_000.0);
            controls.decay.store(Seconds::ZERO);
            controls.force.store(unit(0.9));
            Instance::new(node)
        },
        BOWED,
        RenderConfig::default(),
        &script,
    );
    assert!(report.skipped > 0, "never skipped");
}

#[test]
fn a_clarinet_sounds_its_pitch_under_a_steady_breath() {
    let (node, controls) = Clarinet::<f64>::new(Hz::new(147.0));
    controls.frequency.store(Hz::new(220.0));
    let out = ring(
        Instance::new(node),
        3,
        &blocks(48_000, Source::Constant(0.7)),
    );
    assert_pitch(&out[24_000..], 220.0, 0.01, "blown");
    assert!(out[24_000..].iter().any(|y| y.abs() > 0.05), "no tone");
}

/// The blocks the renderer skips of 4800 frames of `signal` and then `silent` blocks of silence.
fn skipped_after(instance: Instance<f64>, controls: usize, signal: Source, silent: usize) -> usize {
    let mut script = blocks(4_800, signal);
    script.extend(blocks(silent * 64, Source::Silence));
    let shape = Shape {
        signals: 1,
        controls,
    };
    render_honouring_idle(instance, shape, RenderConfig::default(), &script).skipped
}

#[test]
fn a_clarinet_is_skipped_once_the_breath_stops_and_its_bore_is_at_rest() {
    // The dsp's tail here is over three minutes, and the bore is exactly 0 after some 2200 blocks:
    // the 3000 are skipped only by the bore's rest.
    let (node, _) = Clarinet::<f64>::new(Hz::new(147.0));
    let skipped = skipped_after(Instance::new(node), 3, Source::Constant(0.7), 3_000);
    assert!(skipped > 0, "never skipped");
}

#[test]
fn a_string_under_a_still_bow_is_skipped_by_its_tail() {
    // A velocity of 0 under the default force. The tail of a still bow at this decay is some 400
    // blocks, nearly all of it the DC blocker's ring, so of the 700 some are skipped by it.
    let (node, controls) = bowed_wide::<f64>(220.0);
    controls.decay.store(Seconds::new(0.02));
    let skipped = skipped_after(Instance::new(node), 5, Source::Constant(0.2), 700);
    assert!(skipped > 0, "never skipped");
}

#[test]
fn each_control_input_of_a_plucked_and_a_bowed_string_adds_to_its_cell() {
    let pluck = |decay: f64, high: f64| {
        let (node, _) = PluckedString::<f64>::new(Hz::new(480.0), Seconds::new(decay));
        Instance::new(node.with_high_decay(Seconds::new(high)).0)
    };
    assert_input_adds(3, 1, 0.5, || pluck(1.0, 0.25), || pluck(0.5, 0.25));
    assert_input_adds(3, 2, 0.25, || pluck(1.0, 0.5), || pluck(1.0, 0.25));

    // Decay, bow, force and capture, the control inputs 1 to 4.
    let bowed = |values: [f64; 4]| {
        let (node, controls) = bowed_wide::<f64>(480.0);
        let [decay, bow, force, capture] = values;
        controls.decay.store(Seconds::new(decay));
        controls.bow.store(unit(bow));
        controls.force.store(unit(force));
        controls.capture.store(Amplitude::clamped(capture));
        Instance::new(node)
    };
    let base = [0.5, 0.75, 0.5, 0.25];
    for (index, offset) in [(1, 0.5), (2, 0.125), (3, 0.25), (4, 0.25)] {
        let mut moved = base;
        moved[index - 1] += offset;
        assert_input_adds(5, index, offset, || bowed(moved), || bowed(base));
    }
}

#[test]
fn each_control_input_of_a_clarinet_adds_to_its_cell() {
    let clarinet = |closure: f64, reflection: f64| {
        let (node, controls) = Clarinet::<f64>::new(Hz::new(480.0));
        controls.closure.store(Bipolar::clamped(closure));
        controls.reflection.store(Bipolar::clamped(reflection));
        Instance::new(node)
    };
    let base = || clarinet(0.5, -0.75);
    let breath = || blocks(2_048, Source::Constant(0.7));
    assert_adds(breath(), 3, 1, 0.25, || clarinet(0.75, -0.75), base);
    assert_adds(breath(), 3, 2, 0.25, || clarinet(0.5, -0.5), base);
}

#[test]
fn a_pitch_written_to_a_ringing_string_glides_to_it_over_the_grid() {
    let mut script = burst(960);
    script.truncate(12);
    let written = |instance: Instance<f64>, cell: Param<Hz>| {
        instance.with_tweak_at(512, move || cell.store(Hz::new(300.0)))
    };
    let input: Vec<f64> = (0..768)
        .map(|n| Source::Noise(0.5).sample_at(0, 0, n))
        .collect();
    let input: Vec<f64> = (0..768)
        .map(|n| if n < 192 { input[n] } else { 0.0 })
        .collect();
    // The dsp string, gliding over 16 frames from the write on.
    let glided = |mut tick: Box<dyn FnMut(usize, f64) -> f64>| -> Vec<f64> {
        input.iter().enumerate().map(|(n, &x)| tick(n, x)).collect()
    };
    let rate = SampleRate::new(RATE).unwrap();
    let mut string = dsp::KarplusStrong::<f64>::new(LowestPitch::DEFAULT, rate);
    let mut controls = dsp::KarplusStrongControls {
        frequency: Hz::new(220.0),
        decay: Some(Seconds::new(1.0)),
        ..dsp::KarplusStrongControls::DEFAULT
    };
    string.retarget(&controls);
    let want = glided(Box::new(move |n, x| {
        if n == 512 {
            controls.frequency = Hz::new(300.0);
            string.retarget_in(&controls, Samples::new(16));
        }
        string.tick(x)
    }));
    let (node, cells) = PluckedString::<f64>::new(Hz::new(220.0), Seconds::new(1.0));
    let out = ring(written(Instance::new(node), cells.frequency), 2, &script);
    assert_same_bits(&out, &want, "the plucked string");

    let mut string = dsp::WaveguideString::<f64>::new(LowestPitch::DEFAULT, rate);
    let mut controls = dsp::WaveguideControls {
        frequency: Hz::new(220.0),
        decay: Some(Seconds::new(1.0)),
        ..dsp::WaveguideControls::DEFAULT
    };
    string.retarget(&controls);
    let want = glided(Box::new(move |n, x| {
        if n == 512 {
            controls.frequency = Hz::new(300.0);
            string.retarget_in(&controls, Samples::new(16));
        }
        string.tick(x)
    }));
    let (node, cells) = WaveguideString::<f64>::new(Hz::new(220.0), Seconds::new(1.0));
    let out = ring(written(Instance::new(node), cells.frequency), 4, &script);
    assert_same_bits(&out, &want, "the waveguide string");
}

#[test]
fn a_string_damped_while_it_rings_goes_idle_after_the_ring_of_the_new_decay() {
    // A decay time of 10 s, set to 50 ms at the last loud frame: 60 dB in 50 ms is 120 dB in 0.1 s,
    // 4800 frames at 48 kHz, 75 blocks of 64.
    let (node, controls) = PluckedString::<f64>::new(Hz::new(220.0), Seconds::new(10.0));
    let instance = Instance::new(node).with_tweak_at(8 * 64, move || {
        controls.decay.store(Seconds::new(0.05));
    });
    let mut script = vec![Step::new(64, Source::Noise(0.5), Source::Silence); 8];
    script.extend(vec![Step::new(64, Source::Silence, Source::Silence); 400]);
    let shape = Shape {
        signals: 1,
        controls: 2,
    };
    let rendered = render_honouring_idle(instance, shape, RenderConfig::default(), &script);
    let called = script.len() - 8 - rendered.skipped;
    assert!(
        (75..=150).contains(&called),
        "{called} silent blocks before the node was skipped"
    );
}

/// The amplitude of the fundamental of a default node bowed at `velocity`, from 1 to 1.5 s in.
fn default_stroke(hz: f64, velocity: f64) -> f64 {
    let (node, _controls) = bowed_wide::<f64>(hz);
    let out = ring(
        Instance::new(node),
        5,
        &blocks(72_000, Source::Constant(velocity)),
    );
    partial(&out[48_000..], hz).1
}

/// A node's cells as it is made bow hard enough for a slow stroke: a velocity of 0.1 at G3 gives a
/// note, a sawtooth of 1 from peak to peak whose fundamental is near 0.3, where a force of 0.6
/// gives none.
#[test]
fn a_bowed_strings_default_force_speaks_at_a_slow_stroke() {
    let got = default_stroke(196.0, 0.1);
    assert!(got > 0.15, "{got}");
}

/// The loss set on the node is the string's: with the bow off and no loss but it, the partial at
/// 1 kHz falls 60 dB in the loss's time, 0.67 s for a violin's string and 3.5 s for the default, a
/// cello's. To 3%, and the node's longest decay taken with it.
#[test]
fn a_bowed_strings_loss_is_set_on_the_node() {
    for (loss, want) in [(None, 3.5), (Some(BowedLoss::VIOLIN), 0.67)] {
        let (mut node, controls) = bowed_wide::<f64>(200.0);
        if let Some(loss) = loss {
            node = node.with_loss(loss);
        }
        controls.decay.store(MAX_DECAY);
        // One second bowed, then the force's input takes the bow off.
        let mut script = blocks(48_000, Source::Constant(0.2));
        script.extend(driven(
            blocks(24_000, Source::Silence),
            3,
            Source::Constant(-1.0),
        ));
        let out = ring(Instance::new(node), 5, &script);
        let want = 1.0 / (1.0 / want + 1.0 / MAX_DECAY.get());
        let at = |from: usize| partial(&out[from..from + 4_800], 1_000.0).1;
        let time = 60.0 * 0.25 / (20.0 * (at(50_400) / at(62_400)).log10());
        assert!((time / want - 1.0).abs() < 0.03, "{time} s for {want}");
    }
}
