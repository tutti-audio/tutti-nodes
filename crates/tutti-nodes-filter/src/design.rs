//! The response of the filter and the design the dsp crate computes.

use core::ops::RangeInclusive;
use tutti_buffers::Float;
use tutti_dsp_analog_filter::{MAX_DRIVE, MIN_DRIVE};
use tutti_dsp_recursive_design::Sos;
use tutti_dsp_section::{Series, Svf, SvfCoefficients, SvfShape};
use tutti_param::Stepped;
use tutti_units::{Drive, Hz, SampleRate};

/// How often, in frames, the nodes read their controls, and how long a filter takes to move: 16.
///
/// The frames are counted from frame 0 of the graph's outputs.
pub const GRID: usize = 16;

/// The lowest frequency a cutoff or centre can have, 20 Hz: the bottom of what we hear.
///
/// A lower value is read as this one.
pub const MIN_CUTOFF: Hz = Hz::new(20.0);

/// The range of a cutoff or centre control at `rate`: [`MIN_CUTOFF`] up to the highest the dsp's
/// state-variable design takes, 0.499 of the rate.
pub(crate) fn cutoff_range(rate: SampleRate) -> RangeInclusive<Hz> {
    let top = Svf::<f64>::MAX_CUTOFF_OF_RATE * rate.get();
    // At a tiny rate the top is under the lowest cutoff, and the range is the top alone.
    Hz::new(MIN_CUTOFF.get().min(top))..=Hz::new(top)
}

/// The range of a drive control: the dsp's [`MIN_DRIVE`] up to [`MAX_DRIVE`].
pub(crate) fn drive_range() -> RangeInclusive<Drive> {
    MIN_DRIVE..=MAX_DRIVE
}

/// What a [`Svf`](crate::Svf) keeps of a signal.
///
/// The cutoff control sets the corner of a low-pass or high-pass, and the centre of the other
/// responses. The resonance control is the *quality factor* `Q` of all of them: the higher, the
/// sharper the peak or the narrower the band.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Stepped)]
#[non_exhaustive]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Response {
    /// Keeps what is below the cutoff, and falls by 12 dB an octave above it. Gain 1 at DC.
    LowPass,
    /// Keeps what is above the cutoff, and falls by 12 dB an octave below it. Gain 0 at DC.
    HighPass,
    /// Keeps a band around the centre, with a gain of 1 at the centre whatever the `Q`.
    BandPass,
    /// Keeps a band around the centre, with a gain of `Q` at the centre.
    ///
    /// The far sides of the band stay at the same level while `Q` changes, hence the name.
    ConstantSkirtBandPass,
    /// Removes a narrow band around the centre.
    Notch,
    /// Keeps every frequency at gain 1 and shifts the phase around the centre.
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
