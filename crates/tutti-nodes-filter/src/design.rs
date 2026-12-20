//! The response of the filter, the range of its controls and the design the dsp crate computes.

use tutti_buffers::Float;
use tutti_dsp_interpolation::Lerp;
use tutti_dsp_section::{DesignError, Svf, SvfCoefficients};
use tutti_units::{Hz, Q, SampleRate};

/// The frames between two retargets of the filter while a control input is wired.
pub const GRID: usize = 16;

/// The lowest cutoff a control reaches, in hertz: a cutoff below it reads as this.
pub const MIN_CUTOFF: f64 = 20.0;

/// The highest cutoff a control reaches, as a fraction of the sample rate: just under Nyquist,
/// which is half of it.
pub const MAX_CUTOFF_OF_RATE: f64 = 0.499;

/// The lowest resonance a control reaches: a resonance below it reads as this.
pub const MIN_RESONANCE: f64 = 0.01;

/// The highest resonance a control reaches: a resonance above it reads as this.
pub const MAX_RESONANCE: f64 = 1000.0;

/// What the filter passes, a response of the trapezoidal state-variable filter.
///
/// The cutoff control is the corner of a low-pass or a high-pass and the centre of the others;
/// the resonance control is the quality factor `Q` of all of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Response {
    /// Passes what is below the cutoff (a gain of 1 at DC), 12 dB per octave above it.
    LowPass,
    /// Passes what is above the cutoff (a gain of 0 at DC), 12 dB per octave below it.
    HighPass,
    /// Passes a band around the centre, with a gain of `1 / Q` at it.
    BandPass,
    /// Passes a band around the centre, with a gain of 1 at it whatever the `Q`.
    ConstantSkirtBandPass,
    /// Stops a band around the centre.
    Notch,
    /// Passes every frequency at gain 1 and turns the phase around the centre.
    AllPass,
}

/// `cutoff` kept inside `MIN_CUTOFF..=MAX_CUTOFF_OF_RATE * rate`.
pub(crate) fn clamp_cutoff(cutoff: f64, rate: SampleRate) -> f64 {
    cutoff.max(MIN_CUTOFF).min(MAX_CUTOFF_OF_RATE * rate.get())
}

/// `resonance` kept inside `MIN_RESONANCE..=MAX_RESONANCE`.
pub(crate) fn clamp_resonance(resonance: f64) -> f64 {
    resonance.clamp(MIN_RESONANCE, MAX_RESONANCE)
}

/// The coefficients of `response` at `cutoff` and `resonance`, both already in range.
pub(crate) fn design<F: Float + Lerp>(
    response: Response,
    cutoff: f64,
    resonance: f64,
    rate: SampleRate,
) -> Result<SvfCoefficients<F>, DesignError> {
    let (cutoff, q) = (Hz::new(cutoff), Q::clamped(resonance));
    let svf = match response {
        Response::LowPass => Svf::<F>::lowpass(cutoff, q, rate),
        Response::HighPass => Svf::<F>::highpass(cutoff, q, rate),
        Response::BandPass => Svf::<F>::bandpass(cutoff, q, rate),
        Response::ConstantSkirtBandPass => Svf::<F>::bandpass_constant_skirt_gain(cutoff, q, rate),
        Response::Notch => Svf::<F>::notch(cutoff, q, rate),
        Response::AllPass => Svf::<F>::allpass(cutoff, q, rate),
    }?;
    Ok(SvfCoefficients::from(svf))
}
