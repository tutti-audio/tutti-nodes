//! What the `serde` feature saves of a voice allocation's rules: the JSON that pins their names.

#![cfg(feature = "serde")]

use core::fmt::Debug;
use core::num::NonZeroUsize;

use serde::Serialize;
use serde::de::DeserializeOwned;
use tutti_midi_set::Set;
use tutti_midi1::MidiChannel;
use tutti_units::Semitones;
use tutti_universal_sysex::DeviceId;
use tutti_universal_sysex::tuning::{Capacity, Count};
use tutti_voice_allocation::{Mode, Order, ReleasedOrder, Retrigger, Steal, VoiceConfig};

/// `value` writes `json`, and `json` reads back as `value`.
fn saves_as<T: Serialize + DeserializeOwned + PartialEq + Debug>(value: &T, json: &str) {
    assert_eq!(serde_json::to_string(value).unwrap(), json);
    assert_eq!(&serde_json::from_str::<T>(json).unwrap(), value);
}

#[test]
fn each_rule_saves_by_name() {
    saves_as(
        &[Mode::Poly, Mode::Mono, Mode::Legato],
        r#"["Poly","Mono","Legato"]"#,
    );
    saves_as(
        &[Retrigger::Replace, Retrigger::Layer],
        r#"["Replace","Layer"]"#,
    );
    saves_as(
        &[
            Order::Oldest,
            Order::Newest,
            Order::Quietest,
            Order::HighestNote,
            Order::LowestNote,
        ],
        r#"["Oldest","Newest","Quietest","HighestNote","LowestNote"]"#,
    );
    saves_as(
        &[Steal::Never, Steal::By(Order::Quietest)],
        r#"["Never",{"By":"Quietest"}]"#,
    );
    saves_as(
        &[ReleasedOrder::Quietest, ReleasedOrder::LongestAgo],
        r#"["Quietest","LongestAgo"]"#,
    );
}

#[test]
fn a_voice_config_saves_by_name_and_reads_back() {
    let channel = |number| MidiChannel::new(number).unwrap();
    let mut channels = Set::EMPTY;
    channels.insert(channel(2));
    let rules = VoiceConfig::poly(NonZeroUsize::new(3).unwrap())
        .with_mode(Mode::Legato)
        .with_retrigger(Retrigger::Layer)
        .with_steal(Steal::Never)
        .with_released_order(ReleasedOrder::LongestAgo)
        .with_exclusive_groups(true)
        .with_sostenuto(false)
        .with_redamper(true)
        .with_bend_range(Semitones::new(12.0))
        .with_per_note_bend_range(Semitones::new(24.0))
        .with_rhythm_channels(channels)
        .with_switchable_channels(Set::EMPTY)
        .with_recommended_ignores(false)
        .with_tuning_capacity(Capacity::new(
            Count::new(2).unwrap(),
            Count::new(64).unwrap(),
        ))
        .with_device(DeviceId::new(5).unwrap());
    saves_as(
        &rules,
        concat!(
            r#"{"mode":"Legato","retrigger":"Layer","polyphony":3,"steal":"Never","#,
            r#""released_order":"LongestAgo","exclusive_groups":true,"sostenuto":false,"redamper":true,"bend_range":12.0,"#,
            r#""per_note_bend_range":24.0,"rhythm_channels":4,"switchable_channels":0,"#,
            r#""recommended_ignores":false,"tuning":{"banks":2,"programs":64},"device":5}"#,
        ),
    );
}

#[test]
fn a_voice_config_field_left_out_is_the_default_one() {
    let read = |json| serde_json::from_str::<VoiceConfig>(json).unwrap();
    assert_eq!(read("{}"), VoiceConfig::default());
    assert_eq!(
        read(r#"{"mode":"Mono"}"#),
        VoiceConfig::default().with_mode(Mode::Mono)
    );
}

#[test]
fn a_voice_config_value_out_of_range_is_refused() {
    for bad in [
        r#"{"polyphony":0}"#,
        r#"{"device":127}"#,
        r#"{"tuning":{"banks":0}}"#,
    ] {
        let read = serde_json::from_str::<VoiceConfig>(bad);
        assert!(read.is_err(), "{bad} reads as {read:?}");
    }
}
