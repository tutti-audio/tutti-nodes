//! Each formula at points whose result is known without the code under test.

use tutti_nodes_control::Offset;

fn close(got: f64, want: f64) {
    assert!(
        (got - want).abs() <= 1e-12 * want.abs().max(1.0),
        "got {got}, want {want}"
    );
}

#[test]
fn linear_adds_the_offset_to_the_value() {
    assert_eq!(Offset::Linear.apply(0.25, 0.5), 0.75);
    assert_eq!(Offset::Linear.apply(0.25, -0.5), -0.25);
    assert_eq!(Offset::Linear.apply(3.0, 0.0), 3.0);
}

#[test]
fn octaves_scales_the_value_by_two_to_the_offset() {
    assert_eq!(Offset::Octaves.apply(1_000.0, 1.0), 2_000.0);
    assert_eq!(Offset::Octaves.apply(1_000.0, -1.0), 500.0);
    assert_eq!(Offset::Octaves.apply(440.0, 2.0), 1_760.0);
    close(
        Offset::Octaves.apply(1_000.0, 0.5),
        1_000.0 * core::f64::consts::SQRT_2,
    );
}

#[test]
fn decibels_scales_the_value_by_ten_to_the_offset_over_twenty() {
    close(Offset::Decibels.apply(0.5, 20.0), 5.0);
    close(Offset::Decibels.apply(2.0, -20.0), 0.2);
    close(Offset::Decibels.apply(1.0, 40.0), 100.0);
    // 6.0206 dB is a doubling of the amplitude: 20 log10(2).
    close(
        Offset::Decibels.apply(
            1.0,
            20.0 * core::f64::consts::LN_2 / core::f64::consts::LN_10,
        ),
        2.0,
    );
}

#[test]
fn an_offset_of_zero_moves_nothing_in_any_unit() {
    for offset in [Offset::Linear, Offset::Octaves, Offset::Decibels] {
        assert_eq!(offset.apply(123.456, 0.0), 123.456, "{offset:?}");
        assert_eq!(offset.apply(0.0, 0.0), 0.0, "{offset:?}");
    }
}
