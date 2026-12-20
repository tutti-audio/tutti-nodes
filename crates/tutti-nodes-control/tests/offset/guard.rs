//! An offset or a result that is not finite leaves the value as it was.

use tutti_nodes_control::Offset;

const UNITS: [Offset; 3] = [Offset::Linear, Offset::Octaves, Offset::Decibels];

#[test]
fn a_nan_or_infinite_offset_returns_the_value_unchanged() {
    for unit in UNITS {
        for offset in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(unit.apply(440.0, offset), 440.0, "{unit:?} {offset}");
        }
    }
}

#[test]
fn an_offset_whose_result_overflows_returns_the_value_unchanged() {
    assert_eq!(Offset::Octaves.apply(1_000.0, 5_000.0), 1_000.0);
    assert_eq!(Offset::Decibels.apply(1_000.0, 100_000.0), 1_000.0);
    assert_eq!(Offset::Linear.apply(f64::MAX, f64::MAX), f64::MAX);
}

#[test]
fn a_zero_value_stays_zero_where_the_scale_overflows() {
    // `0 * inf` is NaN, which would reach a clamp that keeps NaN.
    assert_eq!(Offset::Octaves.apply(0.0, 5_000.0), 0.0);
}
