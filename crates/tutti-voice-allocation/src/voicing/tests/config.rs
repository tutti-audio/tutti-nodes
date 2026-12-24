//! The rules' constructors and setters.

use super::*;

/// `poly`, `mono` and `legato` differ in the mode alone, `Default` is the
/// polyphonic one, and a setter changes only its own field. The bend
/// defaults are General MIDI's (RP-003's 2 semitones) and M2-104 7.4.13's
/// per-note range has none, and takes M1-100's 48.
#[test]
fn the_rules_constructors_differ_in_mode_and_the_setters_in_one_field() {
    assert_eq!(
        VoiceConfig::poly(NonZeroUsize::new(8).unwrap()),
        VoiceConfig::default()
    );
    assert_eq!(
        VoiceConfig::mono(),
        VoiceConfig::poly(VoiceConfig::DEFAULT_POLYPHONY).with_mode(Mode::Mono)
    );
    assert_eq!(VoiceConfig::legato().mode, Mode::Legato);
    assert_eq!(
        VoiceConfig::poly(NonZeroUsize::new(5).unwrap())
            .polyphony
            .get(),
        5
    );
    assert_eq!(VoiceConfig::default().bend_range, Semitones::new(2.0));
    let r = VoiceConfig::default().with_sostenuto(false);
    assert_eq!(
        r,
        VoiceConfig {
            sostenuto: false,
            ..VoiceConfig::default()
        }
    );
    assert_eq!(VoiceConfig::default().switchable_channels, drum_channels());
    let r = VoiceConfig::default().with_switchable_channels(Set::EMPTY);
    assert_eq!(
        r,
        VoiceConfig {
            switchable_channels: Set::EMPTY,
            ..VoiceConfig::default()
        }
    );
}
