//! The two float widths agree.

use crate::support::{RESPONSES, filter, samples, script};
use tutti_nodes_contract::Source;

/// The bound on the difference of the f32 and f64 output of a filter fed noise of amplitude 0.5,
/// for a Q of at most 2: a few units in the last place of an f32.
const BOUND: f64 = 1e-6;

#[test]
fn f32_and_f64_agree_to_the_bound_for_every_response() {
    for response in RESPONSES {
        let (narrow, _) = filter::<f32>(response, 1_000.0, 2.0);
        let (wide, _) = filter::<f64>(response, 1_000.0, 2.0);
        let script = script(24, 480, Source::Noise(0.5), Source::Silence);
        let (narrow, wide) = (samples(narrow, &script), samples(wide, &script));
        let worst = narrow
            .iter()
            .zip(&wide)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f64::max);
        assert!(worst <= BOUND, "{response:?}: the widths differ by {worst}");
    }
}
