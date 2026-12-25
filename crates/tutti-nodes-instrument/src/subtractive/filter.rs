//! The filters of a [`SubtractiveVoice`](crate::SubtractiveVoice): a kind of filter is a type,
//! with its own cells and state.

use tutti_dsp_section::{Section, Svf, SvfCoefficients};
use tutti_param::{Param, Stepped};
use tutti_units::{Bipolar, Hz, Q, SampleRate};

use crate::channel_ramps::q_factor;

/// The filter of a [`SubtractiveVoice`](crate::SubtractiveVoice), fixed for the voice: a change
/// of kind is another voice, since the two differ in their state and their controls. This trait
/// is sealed; [`SvfFilter`] implements it.
pub trait VoiceFilter: sealed::Filter {}

pub(crate) mod sealed {
    use super::*;

    /// What a voice asks of its filter.
    pub trait Filter: Clone + core::fmt::Debug + Send + 'static {
        /// The cells that are the filter's own.
        type Cells: Clone + core::fmt::Debug + Send + Sync + 'static;
        /// What of those cells changes the response's shape. A change of it is reached in a
        /// straight line between the two sets of coefficients.
        type Shape: Copy + PartialEq + core::fmt::Debug + Send + 'static;
        /// The filter's coefficients, which hold its recurrence.
        type Coefficients: Section<Sample = f64, State: Send> + Send + 'static;

        /// The cells with their first values.
        fn cells() -> Self::Cells;

        /// The resonance, on the filter's own scale, and the shape the cells say.
        fn read(cells: &Self::Cells) -> (f64, Self::Shape);

        /// What Sound Controller 2 (CC 71) at `sound` gives, which a voice moves to in a
        /// straight line.
        fn emphasis(sound: Bipolar) -> f64;

        /// The coefficients for `cutoff`, moved into the filter's range, and `resonance` with
        /// `emphasis` on it.
        fn design(
            &self,
            cutoff: Hz,
            resonance: f64,
            emphasis: f64,
            shape: Self::Shape,
            rate: SampleRate,
        ) -> Self::Coefficients;
    }
}

/// The response of an [`SvfFilter`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Stepped)]
#[non_exhaustive]
pub enum SvfResponse {
    /// Low-pass, 12 dB an octave.
    #[default]
    LowPass,
    /// High-pass, 12 dB an octave.
    HighPass,
    /// Band-pass, with a gain of 1 at the cutoff.
    BandPass,
    /// Notch: all but the cutoff.
    Notch,
}

/// The two-pole state variable filter. CC 71 multiplies its quality factor by `16^x`, `x` from
/// -1 at the value 0 through 0 at 64 to 1 at 127.
#[derive(Clone, Copy, Debug, Default)]
pub struct SvfFilter;

/// The cells of an [`SvfFilter`].
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct SvfCells {
    /// The quality factor; `1 / sqrt(2)`, no peak, at first. It reaches what was written in a
    /// straight line over [`GAIN_RAMP`](crate::GAIN_RAMP).
    pub q: Param<Q>,
    /// The response; low-pass at first. Every response is the same section, so a change is
    /// reached in a straight line over [`GAIN_RAMP`](crate::GAIN_RAMP) with the state kept. A
    /// write during such a change starts when it ends.
    pub response: Param<SvfResponse>,
}

impl sealed::Filter for SvfFilter {
    type Cells = SvfCells;
    type Shape = SvfResponse;
    type Coefficients = SvfCoefficients<f64>;

    fn cells() -> SvfCells {
        SvfCells {
            q: Param::new(Q::clamped(core::f64::consts::FRAC_1_SQRT_2)),
            response: Param::new(SvfResponse::LowPass),
        }
    }

    fn read(cells: &SvfCells) -> (f64, SvfResponse) {
        (cells.q.load().get(), cells.response.load())
    }

    fn emphasis(sound: Bipolar) -> f64 {
        q_factor(sound)
    }

    fn design(
        &self,
        cutoff: Hz,
        resonance: f64,
        emphasis: f64,
        shape: SvfResponse,
        rate: SampleRate,
    ) -> SvfCoefficients<f64> {
        let q = Q::clamped(resonance * emphasis);
        SvfCoefficients::from(match shape {
            SvfResponse::LowPass => Svf::<f64>::lowpass_clamped(cutoff, q, rate),
            SvfResponse::HighPass => Svf::<f64>::highpass_clamped(cutoff, q, rate),
            SvfResponse::BandPass => Svf::<f64>::bandpass_clamped(cutoff, q, rate),
            SvfResponse::Notch => Svf::<f64>::notch_clamped(cutoff, q, rate),
        })
    }
}

impl VoiceFilter for SvfFilter {}
