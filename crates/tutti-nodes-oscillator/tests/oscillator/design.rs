//! `design_min_blep_table`: the table it gives, and what it refuses.

use core::num::NonZeroUsize;
use std::sync::Arc;
use tutti_dsp_fir::{MIN_BLEP_CROSSINGS, MIN_BLEP_OVERSAMPLING};
use tutti_dsp_oscillator::MinBlep;
use tutti_nodes_oscillator::{FirError, MinBlepDesignError, design_min_blep_table};
use tutti_units::Normalized;

fn count(n: usize) -> NonZeroUsize {
    NonZeroUsize::new(n).expect("above zero")
}

#[test]
fn a_designed_table_corrects_a_step_from_its_whole_height_down_to_nothing() {
    const CROSSINGS: usize = MIN_BLEP_CROSSINGS.get();
    let table = design_min_blep_table(MIN_BLEP_OVERSAMPLING, MIN_BLEP_CROSSINGS).expect("a table");
    let span = 2 * CROSSINGS + 1;
    assert_eq!(table.span(), span);
    let mut blep = MinBlep::new(Arc::new(table));
    blep.add_step(Normalized::new(0.0).expect("on the sample"), 1.0);
    // The band-limited step starts at 0, a whole step under the naive one, and ends on it.
    assert_eq!(blep.tick(), -1.0);
    let rest: Vec<f64> = (1..span).map(|_| blep.tick()).collect();
    // Half the span after the step, the correction has all but gone.
    assert!(rest[CROSSINGS..].iter().all(|x| x.abs() < 0.05), "{rest:?}");
    assert_eq!(blep.tick(), 0.0);
}

#[test]
fn a_design_with_too_few_crossings_is_refused_by_the_filter_design() {
    let refused = design_min_blep_table(MIN_BLEP_OVERSAMPLING, count(1));
    assert!(
        matches!(
            refused,
            Err(MinBlepDesignError::Step(FirError::TransitionTooWide { .. }))
        ),
        "{refused:?}"
    );
}
