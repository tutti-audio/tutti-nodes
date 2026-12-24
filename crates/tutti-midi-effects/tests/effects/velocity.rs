//! The velocity laws, and the two meanings of velocity 0.

use assert_no_alloc::assert_no_alloc;
use tutti_midi_effects::{Exponent, VelocityLaw};
use tutti_midi1::{U7, channel_voice};
use tutti_ump::Ump;
use tutti_ump::midi2::{ChannelVoice, Velocity as Velocity16};
use tutti_units::{Bipolar, Gain, Velocity};

use crate::common::{midi1, midi2, note, on_at_pitch};

fn played(velocity: u8) -> Ump {
    midi1(channel_voice::Message::note_on(
        note(60),
        U7::new(velocity).unwrap(),
    ))
}

fn played16(velocity: u16) -> Ump {
    midi2(ChannelVoice::note_on(note(60), Velocity16::new(velocity)))
}

fn applied(curve: VelocityLaw, packet: Ump) -> Ump {
    assert_no_alloc(|| curve.apply(packet))
}

/// Laws that take every velocity to the bottom.
fn to_the_bottom() -> [VelocityLaw; 4] {
    [
        VelocityLaw::Scale(Gain::new(0.0)),
        VelocityLaw::Offset(Bipolar::new(-1.0).unwrap()),
        VelocityLaw::Fixed(Velocity::new(0.0).unwrap()),
        VelocityLaw::Power(Exponent::new(1000.0).unwrap()),
    ]
}

#[test]
fn a_midi1_note_on_never_becomes_velocity_0() {
    for curve in to_the_bottom() {
        for velocity in [1, 64, 126] {
            assert_eq!(applied(curve, played(velocity)), played(1), "{curve:?}");
        }
    }
}

#[test]
fn a_midi1_note_on_at_velocity_0_passes_as_the_note_off_it_is() {
    for curve in [
        VelocityLaw::Fixed(Velocity::new(1.0).unwrap()),
        VelocityLaw::Offset(Bipolar::new(0.5).unwrap()),
    ] {
        assert_eq!(applied(curve, played(0)), played(0), "{curve:?}");
    }
}

#[test]
fn a_midi2_note_on_at_velocity_0_is_a_note_on_the_law_applies_to() {
    for curve in to_the_bottom() {
        assert_eq!(applied(curve, played16(40_000)), played16(0), "{curve:?}");
    }
    let full = VelocityLaw::Fixed(Velocity::new(1.0).unwrap());
    assert_eq!(applied(full, played16(0)), played16(u16::MAX));
    let half = VelocityLaw::Offset(Bipolar::new(0.5).unwrap());
    // Half of 65535, rounded.
    assert_eq!(applied(half, played16(0)), played16(32_768));
}

#[test]
fn each_law_gives_its_figure_in_the_width_of_the_note_on() {
    let square = VelocityLaw::Power(Exponent::new(2.0).unwrap());
    // (64 / 127)^2 * 127 = 32.25, and (32768 / 65535)^2 * 65535 = 16384.25.
    assert_eq!(applied(square, played(64)), played(32));
    assert_eq!(applied(square, played16(32_768)), played16(16_384));
    let double = VelocityLaw::Scale(Gain::new(2.0));
    assert_eq!(applied(double, played(50)), played(100));
    assert_eq!(applied(double, played(100)), played(127));
    assert_eq!(applied(double, played16(40_000)), played16(u16::MAX));
    let down = VelocityLaw::Offset(Bipolar::new(-0.5).unwrap());
    // 100 - 63.5 = 36.5, rounded away from zero.
    assert_eq!(applied(down, played(100)), played(37));
    let fixed = VelocityLaw::Fixed(Velocity::new(0.5).unwrap());
    assert_eq!(applied(fixed, played(3)), played(64));
}

#[test]
fn the_curve_of_exponent_one_keeps_every_velocity() {
    let identity = VelocityLaw::default();
    for velocity in 0..128 {
        assert_eq!(applied(identity, played(velocity)), played(velocity));
    }
    for velocity in 0..=u16::MAX {
        assert_eq!(applied(identity, played16(velocity)), played16(velocity));
    }
}

#[test]
fn a_factor_that_is_no_number_leaves_the_velocity() {
    let broken = VelocityLaw::Scale(Gain::new(f64::NAN));
    assert_eq!(applied(broken, played(77)), played(77));
    assert_eq!(applied(broken, played16(77)), played16(77));
}

#[test]
fn a_note_on_keeps_its_attribute_and_other_messages_pass() {
    let fixed = VelocityLaw::Fixed(Velocity::new(1.0).unwrap());
    // The Note On of `on_at_pitch` is at velocity 0x9000.
    let moved = Ump::masked({
        let mut words = [0; 4];
        words[..2].copy_from_slice(&on_at_pitch(60, 62).words()[..2]);
        words[1] = 0xFFFF_0000 | (words[1] & 0xFFFF);
        words
    });
    assert_eq!(applied(fixed, on_at_pitch(60, 62)), moved);
    for other in [
        midi1(channel_voice::Message::note_off(note(60), U7::MIN)),
        midi2(ChannelVoice::note_off(note(60), Velocity16::new(0))),
        crate::common::control(88, 5),
    ] {
        assert_eq!(applied(fixed, other), other);
    }
}
