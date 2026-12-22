//! The record of the values a design was made for.

use tutti_nodes_control::Aimed;

#[test]
fn the_values_a_record_was_made_with_have_not_moved() {
    let mut aimed = Aimed::new([1_000.0, 0.5]);
    assert!(!aimed.update([1_000.0, 0.5]));
}

#[test]
fn a_changed_value_has_moved_once_and_then_has_not() {
    let mut aimed = Aimed::new([1_000.0, 0.5]);
    assert!(aimed.update([1_000.0, 0.75]));
    assert!(!aimed.update([1_000.0, 0.75]));
    assert!(aimed.update([1_000.0, 0.5]), "back to the first is a move");
}

#[test]
fn values_are_compared_bit_for_bit() {
    let mut aimed = Aimed::new([0.0]);
    assert!(aimed.update([-0.0]), "a negative zero is another value");
    let mut aimed = Aimed::new([f64::NAN]);
    assert!(!aimed.update([f64::NAN]), "a NaN is the NaN it was");
}
