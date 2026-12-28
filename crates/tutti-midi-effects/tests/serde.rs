//! What the `serde` feature saves of each effect's settings: the JSON that pins its names, what
//! reads back from it, and what is refused.

#![cfg(feature = "serde")]

use core::fmt::Debug;

use serde::Serialize;
use serde::de::DeserializeOwned;
use tutti_midi_effects::{
    ArpSettings, DelaySettings, Exponent, Kind, MidiClipConfig, Pass, Pattern, RepeatSettings,
    Routes, Transposition, VelocityLaw,
};
use tutti_midi_set::Set;
use tutti_midi1::MidiChannel;
use tutti_midi1::channel_voice::NoteNumber;
use tutti_ump::{Address, Group};
use tutti_units::{Beat, BeatDuration, Bipolar, Gain, Normalized, Velocity};

/// `value` writes `json`, and `json` reads back as `value`.
fn saves_as<T: Serialize + DeserializeOwned + PartialEq + Debug>(value: &T, json: &str) {
    assert_eq!(serde_json::to_string(value).unwrap(), json);
    assert_eq!(&serde_json::from_str::<T>(json).unwrap(), value);
}

fn refused<T: DeserializeOwned + Debug>(json: &str) {
    let read = serde_json::from_str::<T>(json);
    assert!(read.is_err(), "{json} reads as {read:?}");
}

fn missing_fields_are_the_defaults<T: DeserializeOwned + Default + PartialEq + Debug>() {
    assert_eq!(serde_json::from_str::<T>("{}").unwrap(), T::default());
}

#[test]
fn settings_save_by_name() {
    saves_as(
        &ArpSettings {
            pattern: Pattern::UpDown,
            octaves: 3,
            gate: Normalized::clamped(0.25),
            latch: true,
        },
        r#"{"pattern":"UpDown","octaves":3,"gate":0.25,"latch":true}"#,
    );
    saves_as(
        &[
            Pattern::Up,
            Pattern::Down,
            Pattern::UpDown,
            Pattern::AsPlayed,
            Pattern::Random,
        ],
        r#"["Up","Down","UpDown","AsPlayed","Random"]"#,
    );
    saves_as(
        &DelaySettings {
            repeats: 5,
            decay: Normalized::clamped(0.5),
        },
        r#"{"repeats":5,"decay":0.5}"#,
    );
    saves_as(
        &RepeatSettings {
            gate: Normalized::clamped(0.75),
        },
        r#"{"gate":0.75}"#,
    );
    saves_as(&Transposition(-7), "-7");
}

#[test]
fn a_filter_saves_each_set_as_its_bits() {
    let pass = Pass {
        groups: Set::from_bits(1).unwrap(),
        channels: Set::from_bits(2).unwrap(),
        kinds: [Kind::Note, Kind::Control].into_iter().collect(),
        low: NoteNumber::new(36).unwrap(),
        high: NoteNumber::new(96).unwrap(),
    };
    saves_as::<Pass>(
        &pass,
        r#"{"groups":1,"channels":2,"kinds":9,"low":36,"high":96}"#,
    );
    saves_as(&Kind::PitchBend, r#""PitchBend""#);
}

#[test]
fn a_channel_map_saves_every_route() {
    let from = Address {
        group: Group::MIN,
        channel: MidiChannel::MIN,
    };
    let to = Address {
        group: Group::new(2).unwrap(),
        channel: MidiChannel::new(9).unwrap(),
    };
    let routes = Routes::identity().with(from, to);
    let json = serde_json::to_string(&routes).unwrap();
    assert!(
        json.starts_with(r#"{"to":[[{"group":2,"channel":9},{"group":0,"channel":1},"#),
        "{json}"
    );
    assert_eq!(serde_json::from_str::<Routes>(&json).unwrap(), routes);
}

#[test]
fn each_velocity_law_saves_by_name() {
    saves_as(
        &[
            VelocityLaw::Power(Exponent::new(2.0).unwrap()),
            VelocityLaw::Scale(Gain::new(0.5)),
            VelocityLaw::Offset(Bipolar::new(-0.25).unwrap()),
            VelocityLaw::Fixed(Velocity::new(0.5).unwrap()),
        ],
        r#"[{"Power":2.0},{"Scale":0.5},{"Offset":-0.25},{"Fixed":0.5}]"#,
    );
}

#[test]
fn what_is_left_out_is_the_default() {
    missing_fields_are_the_defaults::<ArpSettings>();
    missing_fields_are_the_defaults::<DelaySettings>();
    missing_fields_are_the_defaults::<RepeatSettings>();
    missing_fields_are_the_defaults::<Pass>();
    missing_fields_are_the_defaults::<Routes>();
}

#[test]
fn a_value_out_of_range_is_refused() {
    for bad in ["0.0", "-1.0"] {
        refused::<Exponent>(bad);
    }
    refused::<VelocityLaw>(r#"{"Power":0.0}"#);
    refused::<VelocityLaw>(r#"{"Offset":2.0}"#);
    refused::<ArpSettings>(r#"{"gate":1.5}"#);
    refused::<DelaySettings>(r#"{"decay":-0.5}"#);
    refused::<Pass>(r#"{"kinds":2048}"#);
    refused::<Pass>(r#"{"low":128}"#);
}

#[test]
fn a_midi_clip_saves_where_it_is_and_reads_back() {
    saves_as(
        &MidiClipConfig::new(Beat::new(16.0))
            .with_content_start(Beat::new(4.0))
            .with_length(BeatDuration::new(8.0)),
        r#"{"start":16.0,"content_start":4.0,"length":8.0}"#,
    );
    saves_as(
        &MidiClipConfig::new(Beat::new(-2.0)),
        r#"{"start":-2.0,"content_start":0.0,"length":null}"#,
    );
    refused::<MidiClipConfig>(r#"{"content_start":0.0,"length":null}"#);
    refused::<MidiClipConfig>(r#"{"start":0.0,"length":null}"#);
}
