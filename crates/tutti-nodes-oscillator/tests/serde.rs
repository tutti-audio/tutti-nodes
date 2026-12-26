//! What the `serde` feature saves of a chaos system: the JSON that pins its names, and what reads back.

#![cfg(feature = "serde")]

use tutti_nodes_oscillator::{
    ChaosSystem, Coefficient, Henon, HenonA, HenonB, Logistic, LogisticRate, Lorenz, Rossler,
    StepSize,
};

#[test]
fn each_chaos_system_saves_by_name() {
    let systems = [
        ChaosSystem::Logistic {
            map: Logistic::new(LogisticRate::new(3.5).unwrap()),
            start: 0.5,
        },
        ChaosSystem::Henon {
            map: Henon::new(HenonA::new(1.4).unwrap(), HenonB::new(0.3).unwrap()),
            start: [0.25, 0.5],
        },
        ChaosSystem::Lorenz {
            flow: Lorenz::new(
                Coefficient::new(1.0).unwrap(),
                Coefficient::new(2.0).unwrap(),
                Coefficient::new(3.0).unwrap(),
            ),
            step: StepSize::new(0.01).unwrap(),
            start: [1.0, 2.0, 3.0],
        },
        ChaosSystem::Rossler {
            flow: Rossler::new(
                Coefficient::new(1.0).unwrap(),
                Coefficient::new(2.0).unwrap(),
                Coefficient::new(3.0).unwrap(),
            ),
            step: StepSize::new(0.02).unwrap(),
            start: [3.0, 2.0, 1.0],
        },
    ];
    let json = serde_json::to_string(&systems).unwrap();
    for name in [
        r#""Logistic":{"map":"#,
        r#""Henon":{"map":"#,
        r#""Lorenz":{"flow":"#,
        r#""step":0.01,"start":[1.0,2.0,3.0]"#,
        r#""Rossler":{"flow":"#,
    ] {
        assert!(json.contains(name), "{name} is not in {json}");
    }
    assert_eq!(
        serde_json::from_str::<[ChaosSystem; 4]>(&json).unwrap(),
        systems
    );
}

/// The settings types of the crates below that this one's API names: a feature that is not
/// forwarded to one fails to build here.
#[test]
fn the_settings_of_the_crates_below_save() {
    fn saves<T: serde::Serialize + serde::de::DeserializeOwned>() {}
    saves::<tutti_nodes_oscillator::NoiseColour>();
    saves::<tutti_nodes_oscillator::OscillatorWave>();
}
