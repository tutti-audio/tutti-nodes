//! The filters of a [`SubtractiveVoice`](crate::SubtractiveVoice): a kind of filter is a type,
//! with its own controls and state.

use tutti_dsp_analog_filter::{LadderCoefficients, LadderControls, clamp_drive};
use tutti_dsp_section::{Section, Svf, SvfCoefficients};
use tutti_param::{Controls, Param, Stepped};
use tutti_units::{Bipolar, Drive, Hz, Q, Resonance, SampleRate};

pub use tutti_dsp_analog_filter::{LadderSaturation, LadderType};

use crate::channel_ramps::q_factor;

/// The filter of a [`SubtractiveVoice`](crate::SubtractiveVoice), chosen when the voice is made.
///
/// A different kind is another voice, since the two differ in their state and their controls.
/// [`SvfFilter`] and [`LadderFilter`] implement it. The trait is sealed: you cannot implement it.
pub trait VoiceFilter: sealed::Filter {}

pub(crate) mod sealed {
    use super::*;

    /// What a voice asks of its filter.
    pub trait Filter: Clone + core::fmt::Debug + Send + 'static {
        /// The cells that are the filter's own.
        type Cells: tutti_param::Controls + Clone + core::fmt::Debug + Send + Sync + 'static;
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

/// What an [`SvfFilter`] lets through.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Stepped)]
#[non_exhaustive]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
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

/// A gentle filter, 12 dB an octave, that can pass low, high, a band, or all but a band.
///
/// It is a two-pole state variable filter. CC 71 multiplies its quality factor by `16^x`, `x` from
/// -1 at the value 0 through 0 at 64 to 1 at 127.
#[derive(Clone, Copy, Debug, Default)]
pub struct SvfFilter;

/// The controls of an [`SvfFilter`].
#[derive(Clone, Debug, Controls)]
#[non_exhaustive]
pub struct SvfCells {
    /// The quality factor, how much the filter rings at the cutoff. `1 / sqrt(2)`, no peak, at
    /// first.
    ///
    /// A new value is reached in a straight line over [`GAIN_RAMP`](crate::GAIN_RAMP).
    pub q: Param<Q>,
    /// The response, low-pass at first.
    ///
    /// All four are one filter, so a change is reached in a straight line over
    /// [`GAIN_RAMP`](crate::GAIN_RAMP) with the state kept. A change made during another starts
    /// when it ends.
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

/// The ladder filter of analog synthesizers: four stages with a feedback that can ring.
///
/// The feedback is solved with no delay (a zero-delay feedback ladder). Its response and its
/// saturators (the `tanh` curves that add warmth) are fixed for the voice.
///
/// CC 71 moves the resonance `r` toward its ends: to `r + x (1 - r)` for `x` above 0 and
/// `r (1 + x)` below, `x` from -1 at the value 0 through 0 at 64 to 1 at 127.
///
/// [`LadderSaturation::PerStage`] costs about an order of magnitude more a frame than
/// [`LadderSaturation::Input`], the default.
///
/// # Examples
///
/// ```
/// use tutti_nodes_instrument::{LadderFilter, LadderSaturation, LadderType};
///
/// let filter = LadderFilter::default();
/// assert_eq!(filter.ladder_type, LadderType::LP24);
/// assert_eq!(filter.saturation, LadderSaturation::Input);
/// ```
#[derive(Clone, Copy, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct LadderFilter {
    /// The response: low-pass or high-pass, 12 or 24 dB an octave.
    pub ladder_type: LadderType,
    /// Where the `tanh` saturators sit.
    pub saturation: LadderSaturation,
}

impl Default for LadderFilter {
    /// Creates the 24 dB low-pass with one saturator, on its input.
    fn default() -> Self {
        Self {
            ladder_type: LadderType::LP24,
            saturation: LadderSaturation::Input,
        }
    }
}

/// The controls of a [`LadderFilter`].
#[derive(Clone, Debug, Controls)]
#[non_exhaustive]
pub struct LadderCells {
    /// The feedback as a part of what makes the ladder ring by itself, 0 at first.
    ///
    /// A new value is reached in a straight line over [`GAIN_RAMP`](crate::GAIN_RAMP).
    pub resonance: Param<Resonance>,
    /// The gain into the loop, 1 at first.
    ///
    /// A new value is reached in a straight line over [`GAIN_RAMP`](crate::GAIN_RAMP). A value out
    /// of the filter's range is moved into it, and one that is not a number is 1.
    pub drive: Param<Drive>,
}

impl sealed::Filter for LadderFilter {
    type Cells = LadderCells;
    type Shape = Drive;
    type Coefficients = LadderCoefficients<f64>;

    fn cells() -> LadderCells {
        LadderCells {
            resonance: Param::new(Resonance::clamped(0.0)),
            drive: Param::new(Drive::UNITY),
        }
    }

    fn read(cells: &LadderCells) -> (f64, Drive) {
        (
            cells.resonance.load().get(),
            clamp_drive(cells.drive.load()),
        )
    }

    fn emphasis(sound: Bipolar) -> f64 {
        sound.get()
    }

    fn design(
        &self,
        cutoff: Hz,
        resonance: f64,
        emphasis: f64,
        drive: Drive,
        rate: SampleRate,
    ) -> LadderCoefficients<f64> {
        let room = if emphasis > 0.0 {
            1.0 - resonance
        } else {
            resonance
        };
        let controls = LadderControls {
            ladder_type: self.ladder_type,
            cutoff,
            resonance: Resonance::clamped(resonance + emphasis * room),
            drive,
            saturation: self.saturation,
        };
        LadderCoefficients::new_clamped(&controls, rate)
    }
}

impl VoiceFilter for LadderFilter {}
