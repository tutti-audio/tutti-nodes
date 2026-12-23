//! The chaos node: the systems' first samples, fixed points and bounds, and the start's refusal.

use crate::support::{coefficient, play_shaped, play_unwired, system};
use tutti_buffers::ChannelMap;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{Shape, Source, assert_near, bits};
use tutti_nodes_oscillator::{
    Chaos, ChaosSystem, Henon, HenonA, HenonB, Logistic, LogisticRate, Lorenz, Rossler, StepSize,
};
use tutti_units::Amplitude;

const SHAPE: Shape = Shape {
    signals: 0,
    controls: 1,
};

fn chaos(system: ChaosSystem, amplitude: f64) -> Chaos<f64> {
    Chaos::new(system, Amplitude::new(amplitude).unwrap())
        .unwrap()
        .0
}

fn step() -> StepSize {
    StepSize::new(0.01).unwrap()
}

#[test]
fn the_logistic_map_at_rate_two_and_a_half_converges_to_its_fixed_point_one_minus_one_over_r() {
    // The fixed point is 0.6, whose output `2x - 1` is 0.2; the multiplier there is `2 - r = -0.5`,
    // so 200 steps are far under 1e-12.
    let rate = LogisticRate::new(2.5).unwrap();
    let out = play_unwired(chaos(ChaosSystem::logistic(rate), 0.5), SHAPE, 256);
    assert_near(out[255], 0.5 * 0.2, 1e-12, "the 256th sample");
    // The first step from 0.3 is `2.5 * 0.3 * 0.7 = 0.525`, whose output is `2 * 0.525 - 1`.
    assert_near(out[0], 0.5 * 0.05, 1e-12, "the first sample");
}

#[test]
fn the_henon_map_leaves_the_origin_for_the_point_one_zero_and_is_fixed_at_its_fixed_point() {
    let (a, b) = (1.4, 0.3);
    let map = Henon::new(HenonA::new(a).unwrap(), HenonB::new(b).unwrap());
    // The origin maps to (1, 0), whose output is 1 / 1.5.
    let out = play_unwired(
        chaos(
            ChaosSystem::henon(HenonA::new(a).unwrap(), HenonB::new(b).unwrap()),
            1.0,
        ),
        SHAPE,
        1,
    );
    assert_near(out[0], 1.0 / 1.5, 1e-12, "the first sample");
    // The fixed point `x = (-(1 - b) + sqrt((1 - b)^2 + 4 a)) / (2 a)`, `y = b x`: the multipliers
    // there are about -1.92 and 0.156, so an orbit started on it drifts by 1.92 a step from the
    // rounding of the start, and 20 steps stay under 1e-9.
    let x = (-(1.0 - b) + ((1.0 - b) * (1.0 - b) + 4.0 * a).sqrt()) / (2.0 * a);
    let out = play_unwired(
        chaos(
            ChaosSystem::Henon {
                map,
                start: [x, b * x],
            },
            1.0,
        ),
        SHAPE,
        20,
    );
    for (n, y) in out.iter().enumerate() {
        assert_near(*y, x / 1.5, 1e-9, &format!("frame {n}"));
    }
}

#[test]
fn the_lorenz_system_started_on_a_fixed_point_stays_on_it_for_two_time_units() {
    // `(sqrt(beta (rho - 1)), sqrt(beta (rho - 1)), rho - 1)` at the classical values, whose output
    // is `x / 25`. The fixed point repels at about 0.09 a unit of time, so the 200 steps of 0.01
    // grow a rounding error of 1e-16 to under 1e-9.
    let x = (8.0 / 3.0 * 27.0_f64).sqrt();
    let flow = Lorenz::classical();
    let out = play_unwired(
        chaos(
            ChaosSystem::Lorenz {
                flow,
                step: step(),
                start: [x, x, 27.0],
            },
            1.0,
        ),
        SHAPE,
        200,
    );
    for (n, y) in out.iter().enumerate() {
        assert_near(*y, x / 25.0, 1e-9, &format!("frame {n}"));
    }
}

#[test]
fn the_rossler_system_started_on_a_fixed_point_stays_on_it_for_two_time_units() {
    // `x = (c - sqrt(c^2 - 4 a b)) / 2`, `y = -x / a`, `z = x / a`, whose output is `x / 15`.
    let (a, b, c) = (0.2_f64, 0.2_f64, 5.7_f64);
    let x = (c - (c * c - 4.0 * a * b).sqrt()) / 2.0;
    let flow = Rossler::new(coefficient(a), coefficient(b), coefficient(c));
    let out = play_unwired(
        chaos(
            ChaosSystem::Rossler {
                flow,
                step: step(),
                start: [x, -x / a, x / a],
            },
            1.0,
        ),
        SHAPE,
        200,
    );
    for (n, y) in out.iter().enumerate() {
        assert_near(*y, x / 15.0, 1e-9, &format!("frame {n}"));
    }
}

#[test]
fn the_flows_start_at_one_one_one_where_the_first_step_follows_the_taylor_series_of_x() {
    // Lorenz at (1, 1, 1): x' = 0, x'' = sigma y' = 260 (y' = rho - 1 - 1 = 26) and
    // x''' = sigma (y'' - x'') = -2843 (y'' = -x z' - y' = 5/3 - 26), so after a step of 0.01
    // x = 1 + 260 h^2 / 2 - 2843 h^3 / 6 = 1.01253.
    let lorenz = ChaosSystem::lorenz(Lorenz::classical(), step());
    let out = play_unwired(chaos(lorenz, 1.0), SHAPE, 1);
    assert_near(out[0], 1.01253 / 25.0, 1e-5, "Lorenz");
    // Rossler at (1, 1, 1): x' = -y - z = -2 and x'' = -(x + a y) - (b + z (x - c)) = 3.3, so
    // x = 1 - 2 h + 3.3 h^2 / 2 = 0.98017.
    let rossler = ChaosSystem::rossler(Rossler::classical(), step());
    let out = play_unwired(chaos(rossler, 1.0), SHAPE, 1);
    assert_near(out[0], 0.98017 / 15.0, 1e-5, "Rossler");
}

#[test]
fn every_classical_system_stays_within_the_amplitude_and_keeps_moving() {
    for which in 6..10 {
        let out = play_unwired(chaos(system(which), 0.5), SHAPE, 100_000);
        assert!(out.iter().all(|y| y.abs() <= 0.5), "system {which}");
        let (low, high) = out
            .iter()
            .fold((f64::MAX, f64::MIN), |(l, h), y| (l.min(*y), h.max(*y)));
        assert!(
            high - low > 0.5,
            "system {which}: the output spans only {low} to {high}"
        );
    }
}

#[test]
fn the_same_system_gives_the_same_samples_bit_for_bit() {
    for which in 6..10 {
        let a = play_unwired(chaos(system(which), 0.5), SHAPE, 4_096);
        let b = play_unwired(chaos(system(which), 0.5), SHAPE, 4_096);
        assert_eq!(bits(&a), bits(&b), "system {which}");
    }
}

#[test]
fn a_start_outside_the_systems_bound_is_refused() {
    let amplitude = Amplitude::new(1.0).unwrap();
    let logistic = Logistic::new(LogisticRate::new(3.9).unwrap());
    // The logistic map lives on the open interval (0, 1).
    for start in [0.0, 1.0, 1.5, f64::NAN] {
        let system = ChaosSystem::Logistic {
            map: logistic,
            start,
        };
        assert!(Chaos::<f64>::new(system, amplitude).is_none(), "{start}");
    }
    // The Henon map's bound is 100 in each coordinate.
    let map = Henon::new(HenonA::new(1.4).unwrap(), HenonB::new(0.3).unwrap());
    let system = ChaosSystem::Henon {
        map,
        start: [101.0, 0.0],
    };
    assert!(Chaos::<f64>::new(system, amplitude).is_none());
}

#[test]
fn an_amplitude_input_of_minus_20_db_divides_the_logistic_output_by_ten() {
    let rate = LogisticRate::new(2.5).unwrap();
    let out = play_shaped(
        chaos(ChaosSystem::logistic(rate), 1.0),
        SHAPE,
        1,
        4,
        &[Source::Constant(-20.0)],
    );
    assert_near(out[0], 0.05 / 10.0, 1e-12, "the first sample");
}

#[test]
fn the_orbit_stays_at_its_start_while_the_amplitude_is_zero() {
    use tutti_graph_node::RenderConfig;
    use tutti_nodes_contract::{Instance, Step, render_honouring_idle};
    let rate = LogisticRate::new(2.5).unwrap();
    let (node, controls) =
        Chaos::<f64>::new(ChaosSystem::logistic(rate), Amplitude::new(0.0).unwrap()).unwrap();
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 3 {
            controls.amplitude.store(Amplitude::new(1.0).unwrap());
        }
    });
    let script = vec![Step::new(16, Source::Silence, Source::Silence); 4];
    let blocks = render_honouring_idle(instance, SHAPE, RenderConfig::default(), &script).blocks;
    // Three silent blocks, then the first step of the orbit from 0.3.
    assert_near(
        blocks[3][0],
        0.05,
        1e-12,
        "the first sample after the silence",
    );
}

#[test]
fn the_ports_of_a_chaos_node_are_the_amplitude_input_then_the_output() {
    let mut node = chaos(system(6), 0.5);
    let (declaration, _) = Node::<f64>::prepare(&mut node, &RenderConfig::default()).unwrap();
    let inputs: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(inputs, [ChannelMap::MONO]);
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [ChannelMap::MONO]);
    assert!(declaration.audio_in_places().is_empty());
}
