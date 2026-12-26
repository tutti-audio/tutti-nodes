//! The response of the filter and the design the dsp crate computes.

use core::ops::RangeInclusive;
use tutti_buffers::Float;
use tutti_dsp_analog_filter::{MAX_DRIVE, MIN_DRIVE};
use tutti_dsp_recursive_design::Sos;
use tutti_dsp_section::{Series, Svf, SvfCoefficients, SvfShape};
use tutti_param::Stepped;
use tutti_units::{Drive, Hz, SampleRate};

/// The frames between two retargets of the filter: the length of the dsp `Filter`'s ramp and the
/// step of the control grid.
pub const GRID: usize = 16;

/// The lowest cutoff or centre frequency of any filter of this crate, 20 Hz: the bottom of the
/// audible band. A cutoff control reads a value below it as this one.
pub const MIN_CUTOFF: Hz = Hz::new(20.0);

/// The range of a cutoff or centre control at `rate`: [`MIN_CUTOFF`] up to the highest the dsp's
/// state-variable design takes, 0.499 of the rate.
pub(crate) fn cutoff_range(rate: SampleRate) -> RangeInclusive<Hz> {
    MIN_CUTOFF..=Hz::new(Svf::<f64>::MAX_CUTOFF_OF_RATE * rate.get())
}

/// The range of a drive control: the dsp's [`MIN_DRIVE`] up to [`MAX_DRIVE`].
pub(crate) fn drive_range() -> RangeInclusive<Drive> {
    MIN_DRIVE..=MAX_DRIVE
}

/// What the filter passes, a response of the trapezoidal state-variable filter.
///
/// The cutoff control is the corner of a low-pass or a high-pass and the centre of the others;
/// the resonance control is the quality factor `Q` of all of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Stepped)]
#[non_exhaustive]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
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

/// The dsp's shape of `response`.
pub(crate) const fn shape(response: Response) -> SvfShape {
    match response {
        Response::LowPass => SvfShape::LowPass,
        Response::HighPass => SvfShape::HighPass,
        Response::BandPass => SvfShape::BandPass,
        Response::ConstantSkirtBandPass => SvfShape::BandPassConstantSkirtGain,
        Response::Notch => SvfShape::Notch,
        Response::AllPass => SvfShape::AllPass,
    }
}

/// The state-variable sections of `sos` as a series with room for `room`. Allocates. Every design
/// of this crate has at most `room` sections by construction (a cut filter of the largest order is
/// 16, the graphic bank 31, a bell or a tilt 1), so the series holds all of them.
pub(crate) fn series<F: Float>(sos: &Sos, room: usize) -> Series<SvfCoefficients<F>> {
    let mut series = Series::with_capacity(room);
    write_series(sos, &mut series);
    series
}

/// Writes the state-variable sections of `sos` over `series`, which has [`series`]' room.
/// Allocates nothing.
pub(crate) fn write_series<F: Float>(sos: &Sos, series: &mut Series<SvfCoefficients<F>>) {
    let made = sos.to_svf_into(series);
    debug_assert!(made.is_ok(), "a design of this crate has the series' room");
}
