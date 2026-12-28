//! General MIDI 2's Global Parameter Control of the reverb and the chorus (sections 4.4 and 4.5),
//! as the control signals an [`Instrument`](crate::Instrument) gives the effect nodes.

use tutti_general_midi::{chorus, reverb};
use tutti_units::{Feedback, Hz, Seconds};

/// How many control outputs the settings take.
pub(crate) const EFFECT_OUTPUTS: usize = 5;

/// The octaves below the initial Mod Rate that a Mod Rate of 0 Hz is given as: `2^-64` of
/// 0.366 Hz, a sweep that stands.
const STOPPED_OCTAVES: f64 = -64.0;

/// The reverb and chorus settings before any Global Parameter Control message.
///
/// An [`Instrument`](crate::Instrument) sends what the messages have changed as signals that add to
/// these. So set a reverb's and a chorus's controls to these values, and wire the instrument's
/// signals to their control inputs. See [Effect settings](crate::Instrument#effect-settings).
///
/// With the `serde` feature they can be saved. Reading refuses a feedback out of
/// [`Feedback`]'s range.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct EffectSettings {
    /// The Reverb Time of the Large Hall, 1.82 s: the time in which the low part of the sound falls
    /// by 60 dB (section 4.4.2).
    ///
    /// It is the `low` decay of an `Fdn`, or the decay of a `Plate`.
    pub reverb_time: Seconds,
    /// The Mod Rate of Chorus 3, 0.366 Hz (sections 4.5.1 and 4.5.2): the rate of a `SweptDelay`.
    pub chorus_rate: Hz,
    /// Half the peak-to-peak Mod Depth of Chorus 3, 3.125 ms (section 4.5.3).
    ///
    /// It is the depth of a `SweptDelay`: how far it moves either side of its centre.
    pub chorus_depth: Seconds,
    /// The Feedback of Chorus 3, 6.104 % (section 4.5.4).
    pub chorus_feedback: Feedback,
}

impl EffectSettings {
    /// Returns the settings of the initial state: the Large Hall reverb and Chorus 3.
    ///
    /// The chorus sends nothing to the reverb then (section 4.5.1).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_instrument::EffectSettings;
    ///
    /// let initial = EffectSettings::initial();
    /// assert!((initial.reverb_time.get() - 1.82).abs() < 0.01);
    /// assert!((initial.chorus_rate.get() - 0.366).abs() < 0.001);
    /// ```
    #[must_use]
    pub fn initial() -> Self {
        Self::from_parameters(reverb::Parameters::default(), chorus::Parameters::default())
    }

    fn from_parameters(reverb: reverb::Parameters, chorus: chorus::Parameters) -> Self {
        Self {
            reverb_time: reverb::time(reverb.time),
            chorus_rate: chorus::mod_rate(chorus.mod_rate),
            chorus_depth: Seconds::new(chorus::mod_depth(chorus.mod_depth).get() / 2.0),
            chorus_feedback: Feedback::clamped(chorus::feedback(chorus.feedback).get()),
        }
    }
}

/// The value of each control output for what the Reverb and the Chorus are set to, in the order
/// of the outputs: the Reverb Time in seconds from the initial one, the Mod Rate in octaves from
/// it, the depth in seconds from it, the Feedback from it, and the level of the Chorus's send to
/// the Reverb. All are `+0.0` in the initial status.
pub(crate) fn outputs(
    reverb: reverb::Parameters,
    chorus: chorus::Parameters,
) -> [f64; EFFECT_OUTPUTS] {
    let initial = EffectSettings::initial();
    let now = EffectSettings::from_parameters(reverb, chorus);
    let rate = (now.chorus_rate.get() / initial.chorus_rate.get()).log2();
    [
        now.reverb_time.get() - initial.reverb_time.get(),
        rate.max(STOPPED_OCTAVES),
        now.chorus_depth.get() - initial.chorus_depth.get(),
        now.chorus_feedback.get() - initial.chorus_feedback.get(),
        chorus::send_to_reverb(chorus.send_to_reverb).get(),
    ]
}
