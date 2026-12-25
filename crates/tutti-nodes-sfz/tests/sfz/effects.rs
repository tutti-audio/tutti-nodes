//! The effect plan a load makes of a file.

use tutti_nodes_sfz::EffectPlan;
use tutti_sfz_file::{Bus, Effect, EffectKind};
use tutti_units::{Normalized, Seconds};

use crate::support::loaded;

fn plan(effects: &str) -> EffectPlan {
    loaded::<f64>(&format!("<region> sample=c1.wav\n{effects}"))
        .effects()
        .clone()
}

fn part(value: f64) -> Normalized {
    Normalized::new(value).expect("a part")
}

/// The kind each effect states, by its name here.
fn kinds(effects: &[Effect]) -> Vec<&'static str> {
    effects
        .iter()
        .map(|effect| match effect.kind {
            EffectKind::Delay(_) => "delay",
            EffectKind::Reverb(_) => "fverb",
            EffectKind::Gate(_) => "gate",
            EffectKind::Limiter => "limiter",
            EffectKind::Phaser(_) => "phaser",
            _ => "another",
        })
        .collect()
}

#[test]
fn a_file_without_effects_is_the_first_output_alone() {
    let plan = plan("");
    assert_eq!(plan.direct_to_main, part(1.0));
    assert!(plan.main.is_empty() && plan.unrouted.is_empty());
    for bus in &plan.fx {
        assert!(bus.effects.is_empty());
        assert_eq!((bus.to_main, bus.to_mix), (part(0.0), part(0.0)));
    }
}

/// An effect is on the bus it states, `main` where it states none, after those before it in the
/// file whatever its `dsp_order` says.
#[test]
fn each_bus_has_its_effects_in_the_order_of_the_file() {
    let plan = plan(
        "<effect> bus=fx4 type=gate
         <effect> type=limiter dsp_order=3
         <effect> bus=main type=phaser dsp_order=1
         <effect> bus=fx1 type=delay
         <effect> bus=aux1 type=gate
         <effect> bus=midi type=limiter
         <effect> bus=fx1 type=fverb",
    );
    assert_eq!(kinds(&plan.main), ["limiter", "phaser"]);
    assert_eq!(kinds(&plan.fx[0].effects), ["delay", "fverb"]);
    assert!(plan.fx[1].effects.is_empty() && plan.fx[2].effects.is_empty());
    assert_eq!(kinds(&plan.fx[3].effects), ["gate"]);
    assert_eq!(
        plan.unrouted.iter().map(|e| e.bus).collect::<Vec<_>>(),
        [Bus::Aux(1), Bus::Midi]
    );
}

#[test]
fn the_gains_are_the_files() {
    let plan = plan(
        "<effect> directtomain=50 fx1tomain=10 fx1tomix=20 fx2tomain=30 fx2tomix=40
         <effect> bus=fx3 fx3tomain=60 fx3tomix=70 fx4tomain=80 fx4tomix=90",
    );
    assert_eq!(plan.direct_to_main, part(0.5));
    let gains = plan.fx.map(|bus| (bus.to_main.get(), bus.to_mix.get()));
    assert_eq!(gains, [(0.1, 0.2), (0.3, 0.4), (0.6, 0.7), (0.8, 0.9)]);
}

/// A setting the file does not state stays unstated.
#[test]
fn an_effect_has_the_settings_the_file_states() {
    let plan = plan("<effect> bus=fx2 type=delay delay_timel=0.25 delay_wet=40");
    let EffectKind::Delay(settings) = &plan.fx[1].effects[0].kind else {
        panic!("a delay: {:?}", plan.fx[1].effects);
    };
    assert_eq!(settings.left.time, Some(Seconds::new(0.25)));
    assert_eq!(settings.wet, Some(part(0.4)));
    assert_eq!((settings.dry, settings.feedback), (None, None));
}
