//! What a file asks of the effects after an instrument: the node makes none.

use tutti_sfz_file::{Bus, Effect, Sfz};
use tutti_units::Normalized;

/// The effects a file states and the gains between their buses and the output, as the
/// specification's routing graph has them (`assets/img/effect/routing.svg`):
///
/// - the node's first output goes through the effects of [`main`](Self::main), then times
///   [`direct_to_main`](Self::direct_to_main) to the output;
/// - its send `N` goes through the effects of [`fx`](Self::fx)`[N - 1]`, then to the output
///   times [`to_main`](EffectBus::to_main) plus [`to_mix`](EffectBus::to_mix). The graph's Mix
///   is added to the output as it is, so the two are two gains side by side.
///
/// A bus with no effects passes what it is given to its gains. The node's other outputs go
/// past all of this: the specification has one set of buses. `sfizz` has one for each output,
/// by an `output` under `<effect>`, which is not read here.
///
/// The effects of a bus are in the order of the file. `dsp_order` states a signal flow of one
/// player's effect block, not a place among them, and is passed on with the rest.
///
/// A setting the file does not state is `None`: the specification gives no defaults. What an
/// `*_onccN` makes of a setting is [`Bank::effect_value`](tutti_sfz::Bank::effect_value)'s,
/// of [`LoadedSfz::bank`](crate::LoadedSfz::bank); each of an effect's
/// [`modulations`](Effect::modulations) states the `*_smoothccN` time the app gives the
/// controller's value.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct EffectPlan {
    /// The effects of the `main` bus.
    pub main: Box<[Effect]>,
    /// `directtomain`: 1 where the file does not state it.
    pub direct_to_main: Normalized,
    /// The buses `fx1` to `fx4`.
    pub fx: [EffectBus; 4],
    /// The effects of a bus the routing graph has none of (`aux1` to `aux8`, `midi`).
    pub unrouted: Box<[Effect]>,
}

/// One of the buses `fx1` to `fx4`.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct EffectBus {
    /// Its effects.
    pub effects: Box<[Effect]>,
    /// `fxNtomain`: 0 where the file does not state it.
    pub to_main: Normalized,
    /// `fxNtomix`: 0 where the file does not state it.
    pub to_mix: Normalized,
}

impl EffectPlan {
    pub(crate) fn of(sfz: &Sfz) -> Self {
        let mut main = Vec::new();
        let mut fx: [Vec<Effect>; 4] = Default::default();
        let mut unrouted = Vec::new();
        for effect in sfz.effects() {
            let bus = match effect.bus {
                Bus::Main => Some(&mut main),
                Bus::Fx(number) => usize::from(number)
                    .checked_sub(1)
                    .and_then(|at| fx.get_mut(at)),
                _ => None,
            };
            bus.unwrap_or(&mut unrouted).push(effect.clone());
        }
        let routing = sfz.routing();
        let mut at = 0;
        let fx = fx.map(|effects| {
            let bus = EffectBus {
                effects: effects.into(),
                to_main: routing.to_main[at],
                to_mix: routing.to_mix[at],
            };
            at += 1;
            bus
        });
        Self {
            main: main.into(),
            direct_to_main: routing.direct_to_main,
            fx,
            unrouted: unrouted.into(),
        }
    }
}
