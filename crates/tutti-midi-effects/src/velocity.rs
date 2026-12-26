//! [`VelocityLaw`].

use tutti_midi1::{U7, channel_voice};
use tutti_ump::midi2::{ChannelVoice, Velocity as Velocity16};
use tutti_ump::{Message, Ump};
use tutti_units::{Bipolar, Gain, Real, Velocity};

/// The exponent of a velocity curve: a number above 0.
///
/// Below 1 the curve raises soft notes, above 1 it lowers them, and 1 keeps every velocity.
///
/// # Examples
///
/// ```
/// use tutti_midi_effects::Exponent;
///
/// assert_eq!(Exponent::new(2.0).map(Exponent::get), Some(2.0));
/// assert_eq!(Exponent::new(0.0), None);
/// assert_eq!(Exponent::new(f64::NAN), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub struct Exponent(f64);

impl Exponent {
    /// The exponent that keeps every velocity.
    pub const ONE: Self = Self(1.0);

    /// Returns the exponent `value`, or `None` if it is not finite and above 0.
    ///
    /// See [`Exponent`] for an example.
    #[must_use]
    pub const fn new(value: f64) -> Option<Self> {
        if value > 0.0 && value < f64::INFINITY {
            Some(Self(value))
        } else {
            None
        }
    }

    /// Returns the number.
    ///
    /// See [`Exponent`] for an example.
    #[must_use]
    pub const fn get(self) -> f64 {
        self.0
    }
}

/// An exponent is saved as its number.
#[cfg(feature = "serde")]
impl serde::Serialize for Exponent {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_f64(self.0)
    }
}

/// Read back through [`Exponent::new`].
#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for Exponent {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = <f64 as serde::Deserialize>::deserialize(deserializer)?;
        Self::new(value).ok_or_else(|| {
            serde::de::Error::custom(format_args!(
                "an exponent is a finite number above 0, not {value}"
            ))
        })
    }
}

/// What the velocity of each Note On becomes.
///
/// The *velocity* of a note says how hard its key was struck. Use a law to make a keyboard feel
/// heavier or lighter.
///
/// The law reads the velocity as a fraction of full scale, 0 to 1: of the 7 bits of a MIDI 1.0 Note
/// On, or the 16 bits of a MIDI 2.0 one. The result, kept inside 0 to 1, is written in the same
/// width. A result that is not a number (a [`Gain`] of NaN) leaves the velocity as it was.
///
/// A packet keeps its protocol. Every message but a Note On passes as it is, a Note Off and its
/// release velocity too.
///
/// # Velocity 0
///
/// - A MIDI 1.0 Note On never becomes velocity 0, which would be a Note Off (MIDI 1.0 Detailed
///   Specification, page 10): the least it becomes is 1.
/// - A MIDI 1.0 Note On at velocity 0 is a Note Off, and passes as it is.
/// - A MIDI 2.0 Note On at velocity 0 is a Note On (M2-104 section 7.4.2): the law applies to it,
///   and it may stay 0 or become it. A translator to MIDI 1.0 writes such a velocity as 1.
///
/// A High Resolution Velocity Prefix (CC 88) is a Control Change and passes as it is: the law reads
/// and writes the 7 bits of the Note On.
///
/// # Examples
///
/// Half as hard. The last byte of each packet is the velocity, here 100 and then 1:
///
/// ```
/// use tutti_midi_effects::VelocityLaw;
/// use tutti_ump::Ump;
/// use tutti_units::Gain;
///
/// let half = VelocityLaw::Scale(Gain::new(0.5));
/// assert_eq!(half.apply(Ump::masked([0x2090_3C64, 0, 0, 0])), Ump::masked([0x2090_3C32, 0, 0, 0]));
/// assert_eq!(half.apply(Ump::masked([0x2090_3C01, 0, 0, 0])), Ump::masked([0x2090_3C01, 0, 0, 0]));
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum VelocityLaw {
    /// The velocity to the power of the exponent.
    Power(Exponent),
    /// The velocity times a factor.
    Scale(Gain),
    /// The velocity plus an amount, in fractions of full scale.
    Offset(Bipolar),
    /// This velocity, whatever was played.
    Fixed(Velocity),
}

impl Default for VelocityLaw {
    /// The curve that keeps every velocity.
    fn default() -> Self {
        Self::Power(Exponent::ONE)
    }
}

impl VelocityLaw {
    /// Returns the packet with the velocity of its Note On moved by the law.
    ///
    /// Any other packet comes back as it is.
    ///
    /// See [`VelocityLaw`] for an example.
    #[must_use]
    pub fn apply(&self, packet: Ump) -> Ump {
        match packet.decode() {
            Ok(Message::Midi1ChannelVoice(
                address,
                channel_voice::Message::NoteOn { note, velocity },
            )) if velocity.get() != 0 => {
                // The result is in 1..=127, so the cast and the constructor keep it.
                let moved = self.scaled(f64::from(velocity.get()), 127.0).max(1.0) as u8;
                let velocity = U7::masked(moved);
                Message::midi1(address, channel_voice::Message::NoteOn { note, velocity }).into()
            }
            Ok(Message::Midi2ChannelVoice(
                address,
                ChannelVoice::NoteOn {
                    note,
                    velocity,
                    attribute,
                },
            )) => {
                // The result is in 0..=65535, so the cast keeps it.
                let moved = self.scaled(f64::from(velocity.get()), 65_535.0) as u16;
                Message::midi2(
                    address,
                    ChannelVoice::NoteOn {
                        note,
                        velocity: Velocity16::new(moved),
                        attribute,
                    },
                )
                .into()
            }
            _ => packet,
        }
    }

    /// The law at `velocity` out of `full`, rounded to a step of it.
    fn scaled(&self, velocity: f64, full: f64) -> f64 {
        let played = velocity / full;
        let moved = match *self {
            Self::Power(exponent) => Real::powf(played, exponent.get()),
            Self::Scale(factor) => played * factor.get(),
            Self::Offset(amount) => played + amount.get(),
            Self::Fixed(fixed) => fixed.get(),
        };
        let moved = if moved.is_nan() { played } else { moved };
        Real::round(moved.clamp(0.0, 1.0) * full)
    }
}
