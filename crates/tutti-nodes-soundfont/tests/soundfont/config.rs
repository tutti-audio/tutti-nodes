//! The settings of the instrument: what the default plays of a General MIDI file.

use std::sync::Arc;

use tutti_nodes_soundfont::{SoundFontConfig, soundfont_instrument};
use tutti_soundfont::Bank;
use tutti_voice_allocation::tutti_midi_set::Set;

use crate::support::{HALF, QUARTER, file, load, on_to, preset, streams, zone};

/// The blocks a note takes to reach its level.
const BLOCKS: usize = 64;

/// A melody preset sounding [`HALF`] and a percussion preset, of bank 128, sounding [`QUARTER`].
fn melody_and_drums() -> Arc<Bank> {
    load(&file(
        vec![preset(0, 0, 0), preset(128, 0, 1)],
        vec![
            vec![zone((0, 127), HALF, &[])],
            vec![zone((0, 127), QUARTER, &[])],
        ],
    ))
}

/// The level of a note of a sample of `sample` of full scale, at full velocity with everything else
/// at its start: CC 7 at 100 multiplies by its square, and a SoundFont pans linearly, so in the
/// centre each side has half.
fn note_of(sample: f64) -> f64 {
    sample * (100.0_f64 / 127.0).powi(2) * 0.5
}

/// The left output once the notes of `keys` on `channel` (counted from 0) have reached their level.
fn level(config: SoundFontConfig, channel: u8, keys: impl Iterator<Item = u8>) -> f64 {
    let node = soundfont_instrument(config, melody_and_drums()).0;
    let events: Vec<_> = keys.map(|key| on_to(0, channel, key, 127)).collect();
    let [left, ..] = streams(node, events, BLOCKS);
    left[left.len() - 1]
}

fn near(got: f64, want: f64) {
    assert!((got - want).abs() < 1e-4, "got {got}, want {want}");
}

#[test]
fn channel_10_plays_the_drums_by_default() {
    let config = SoundFontConfig::default();
    near(level(config, 9, [60].into_iter()), note_of(0.25));
    near(level(config, 0, [60].into_iter()), note_of(0.5));
}

#[test]
fn channel_10_with_no_rhythm_channel_plays_the_melody_preset() {
    let mut config = SoundFontConfig::default();
    config.voices = config.voices.with_rhythm_channels(Set::EMPTY);
    near(level(config, 9, [60].into_iter()), note_of(0.5));
}

#[test]
fn the_default_has_64_voices() {
    let config = SoundFontConfig::default();
    near(level(config, 0, 0..64), 64.0 * note_of(0.5));
    // The 65th takes the place of one.
    near(level(config, 0, 0..65), 64.0 * note_of(0.5));
}

#[cfg(feature = "serde")]
#[test]
fn the_settings_are_saved_and_read_back_and_a_missing_one_is_the_default() {
    let config = SoundFontConfig {
        channel: Some(tutti_ump::midi1::MidiChannel::new(3).unwrap()),
        ..SoundFontConfig::default()
    };
    let saved = serde_json::to_string(&config).expect("saved");
    let read: SoundFontConfig = serde_json::from_str(&saved).expect("read");
    assert_eq!(read, config);
    let empty: SoundFontConfig = serde_json::from_str("{}").expect("read");
    assert_eq!(empty, SoundFontConfig::default());
}
