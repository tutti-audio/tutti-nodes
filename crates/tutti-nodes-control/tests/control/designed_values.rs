//! The record of the values a design was made for.

use tutti_nodes_control::DesignedValues;

#[test]
fn the_values_a_record_was_made_with_have_not_moved() {
    let mut designed = DesignedValues::new([1_000.0, 0.5]);
    assert!(!designed.update([1_000.0, 0.5]));
}

#[test]
fn a_changed_value_has_moved_once_and_then_has_not() {
    let mut designed = DesignedValues::new([1_000.0, 0.5]);
    assert!(designed.update([1_000.0, 0.75]));
    assert!(!designed.update([1_000.0, 0.75]));
    assert!(
        designed.update([1_000.0, 0.5]),
        "back to the first is a move"
    );
}

#[test]
fn values_are_compared_bit_for_bit() {
    let mut designed = DesignedValues::new([0.0]);
    assert!(designed.update([-0.0]), "a negative zero is another value");
    let mut designed = DesignedValues::new([f64::NAN]);
    assert!(!designed.update([f64::NAN]), "a NaN is the NaN it was");
}
