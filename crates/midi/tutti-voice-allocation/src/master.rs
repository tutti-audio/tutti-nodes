//! [`MasterGain`]: what the Master Volume and Balance a [`Master`] keeps make
//! of a device's output.
//!
//! The volume's curve is General MIDI 2's
//! ([`tutti_general_midi::master::gain`]). **The balance's curve** is chosen here, since the
//! spec names it (the effect of a balance control on a stereo amplifier) and
//! does not give it: the knob attenuates the side it turns away from, linearly
//! in amplitude, and leaves the other at unity: `0x2000`, the centre, is unity
//! on both sides, `0` is the right side off and `0x3FFF` the left side off.

use tutti_midi1::U14;
use tutti_units::Amplitude;
use tutti_universal_sysex::device_control::master::Master;

/// The centre of Master Balance (`40 00`).
const CENTRE: u16 = U14::CENTER.get();

/// The gain a device's output is multiplied by: the Master Volume on both
/// sides, and the Master Balance's attenuation of one of them. Unity until a
/// Universal message says otherwise.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MasterGain {
    /// The left side's gain.
    pub left: Amplitude,
    /// The right side's gain.
    pub right: Amplitude,
}

impl MasterGain {
    /// No change: the defaults.
    pub const UNITY: Self = Self {
        left: Amplitude::UNITY,
        right: Amplitude::UNITY,
    };

    /// The gain `master`'s volumes and balances make of both sides.
    pub(crate) fn from_master(master: &Master) -> Self {
        let volume = tutti_general_midi::master::gain(master).get();
        let side = |balanced: fn(U14) -> f64| {
            let balance = master.balances().into_iter().map(balanced);
            Amplitude::clamped(volume * balance.product::<f64>())
        };
        Self {
            left: side(left_gain),
            right: side(right_gain),
        }
    }
}

/// The left side: unity up to the centre, then falling linearly to 0 at the top.
fn left_gain(balance: U14) -> f64 {
    let b = balance.get();
    if b <= CENTRE {
        1.0
    } else {
        f64::from(U14::MAX.get() - b) / f64::from(U14::MAX.get() - CENTRE)
    }
}

/// The right side: 0 at the bottom, rising linearly to unity at the centre.
fn right_gain(balance: U14) -> f64 {
    let b = balance.get();
    if b >= CENTRE {
        1.0
    } else {
        f64::from(b) / f64::from(CENTRE)
    }
}
