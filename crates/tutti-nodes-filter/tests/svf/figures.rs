//! The response of each filter at points whose gain is known from the analog prototype.
//!
//! The trapezoidal design is the bilinear transform of `H(s)` with the cutoff pre-warped, so the
//! digital gain at the cutoff is the prototype's gain at `s = j`: a low-pass or a high-pass has gain
//! `Q`, the constant-skirt band-pass `Q`, the band-pass 1, the notch 0 and the all-pass 1.

use crate::support::{gain_at, step_response};
use tutti_nodes_filter::Response;

const CUTOFF: f64 = 1_000.0;
const Q: f64 = 2.0;

fn near(got: f64, want: f64, bound: f64, what: &str) {
    assert!(
        (got - want).abs() <= bound,
        "{what}: got {got}, want {want} within {bound}"
    );
}

#[test]
fn a_low_pass_has_gain_one_at_dc_and_q_at_the_cutoff() {
    let settled = *step_response(Response::LowPass, CUTOFF, Q).last().unwrap();
    near(settled, 1.0, 1e-9, "DC gain");
    near(
        gain_at(Response::LowPass, CUTOFF, Q, 1_000.0),
        Q,
        1e-6,
        "gain at the cutoff",
    );
}

#[test]
fn a_butterworth_low_pass_is_3_db_down_at_the_cutoff() {
    let butterworth = std::f64::consts::FRAC_1_SQRT_2;
    near(
        gain_at(Response::LowPass, CUTOFF, butterworth, 1_000.0),
        butterworth,
        1e-6,
        "gain at the cutoff",
    );
}

#[test]
fn a_low_pass_two_octaves_above_the_cutoff_has_the_warped_prototype_gain() {
    // The prototype `1 / (s^2 + s / Q + 1)` at `s = j w`, where the bilinear map puts the analog
    // frequency `w` at `tan(pi f / rate) / tan(pi cutoff / rate)`.
    let butterworth = std::f64::consts::FRAC_1_SQRT_2;
    let warp = (std::f64::consts::PI * 4_000.0 / 48_000.0).tan()
        / (std::f64::consts::PI * 1_000.0 / 48_000.0).tan();
    let want = 1.0 / ((1.0 - warp * warp).powi(2) + (warp / butterworth).powi(2)).sqrt();
    near(
        gain_at(Response::LowPass, CUTOFF, butterworth, 4_000.0),
        want,
        1e-6,
        "gain two octaves up",
    );
}

#[test]
fn a_high_pass_has_gain_zero_at_dc_and_q_at_the_cutoff() {
    let settled = *step_response(Response::HighPass, CUTOFF, Q).last().unwrap();
    near(settled, 0.0, 1e-9, "DC gain");
    near(
        gain_at(Response::HighPass, CUTOFF, Q, 1_000.0),
        Q,
        1e-6,
        "gain at the cutoff",
    );
}

#[test]
fn a_band_pass_has_gain_one_at_its_centre_and_zero_at_dc() {
    let settled = *step_response(Response::BandPass, CUTOFF, Q).last().unwrap();
    near(settled, 0.0, 1e-9, "DC gain");
    near(
        gain_at(Response::BandPass, CUTOFF, Q, 1_000.0),
        1.0,
        1e-6,
        "gain at the centre",
    );
}

#[test]
fn a_constant_skirt_band_pass_has_gain_q_at_its_centre() {
    near(
        gain_at(Response::ConstantSkirtBandPass, CUTOFF, Q, 1_000.0),
        Q,
        1e-6,
        "gain at the centre",
    );
}

#[test]
fn a_notch_has_gain_one_at_dc_and_zero_at_its_centre() {
    let settled = *step_response(Response::Notch, CUTOFF, Q).last().unwrap();
    near(settled, 1.0, 1e-9, "DC gain");
    near(
        gain_at(Response::Notch, CUTOFF, Q, 1_000.0),
        0.0,
        1e-6,
        "gain at the centre",
    );
}

#[test]
fn an_all_pass_has_gain_one_everywhere() {
    for hz in [100.0, 1_000.0, 5_000.0, 15_000.0] {
        near(
            gain_at(Response::AllPass, CUTOFF, Q, hz),
            1.0,
            1e-6,
            &format!("gain at {hz} Hz"),
        );
    }
}
