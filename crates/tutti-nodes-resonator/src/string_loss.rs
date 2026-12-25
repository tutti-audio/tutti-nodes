//! What a plucked string node's dsp is asked to lose.

use tutti_dsp_waveguide::{DecayPoint, GuitarStrings, StringLoss};
use tutti_units::{Hz, SampleRate, Seconds};

/// The loss of a string at `frequency` that rings for `decay`: `fixed`, or, where the node has a
/// high decay time, `high` seconds at the upper frequency a guitar string is designed through.
pub(crate) fn string_loss(
    fixed: StringLoss,
    high: Option<f64>,
    frequency: f64,
    decay: f64,
    rate: SampleRate,
) -> StringLoss {
    match high {
        None => fixed,
        Some(time) => {
            // The frequency depends on the note and the rate alone, not on the set of strings.
            let point =
                GuitarStrings::Nylon.upper_point(Hz::new(frequency), Seconds::new(decay), rate);
            StringLoss::Fitted {
                high: DecayPoint {
                    time: Seconds::new(time),
                    ..point
                },
            }
        }
    }
}
