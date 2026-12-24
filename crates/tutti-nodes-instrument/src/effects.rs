//! General MIDI 2's Global Parameter Control of the reverb and the chorus (sections 4.4 and 4.5),
//! as the control signals an [`Instrument`](crate::Instrument) gives the effect nodes.

use tutti_general_midi::{chorus, reverb};
use tutti_units::{Feedback, Hz, Seconds};

/// How many control outputs the settings take.
pub(crate) const EFFECT_OUTPUTS: usize = 5;

/// The octaves below the initial Mod Rate that a Mod Rate of 0 Hz is given as: `2^-64` of
/// 0.366 Hz, a sweep that stands.
const STOPPED_OCTAVES: f64 = -64.0;

/// What General MIDI 2 sets the reverb and the chorus to before any Global Parameter Control
/// message, in the units of the effect nodes' cells.
///
/// An [`Instrument`](crate::Instrument) gives what the messages have changed as offsets from
/// these, so a reverb and a chorus wired to it take their cells from here.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EffectSettings {
    /// The Reverb Time of the Large Hall, 1.82 s: the time in which the low part of the sound
    /// falls by 60 dB (section 4.4.2). It is the `low` decay of an `Fdn` or the decay of a
    /// `Plate`.
    pub reverb_time: Seconds,
    /// The Mod Rate of Chorus 3, 0.366 Hz (sections 4.5.1 and 4.5.2): the rate of a
    /// `SweptDelay`.
    pub chorus_rate: Hz,
    /// Half the peak-to-peak Mod Depth of Chorus 3, 3.125 ms (section 4.5.3): the depth of a
    /// `SweptDelay`, which is how far it moves either side of its centre.
    pub chorus_depth: Seconds,
    /// The Feedback of Chorus 3, 6.104 % (section 4.5.4).
    pub chorus_feedback: Feedback,
}

impl EffectSettings {
    /// The settings of the initial status: the Large Hall and Chorus 3. The Chorus sends nothing
    /// to the Reverb then (section 4.5.1).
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
