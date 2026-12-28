//! What the `serde` feature saves of a subtractive synth's choices and of an instrument's
//! settings: the JSON that pins their names.

#![cfg(feature = "serde")]

use core::fmt::Debug;

use serde::Serialize;
use serde::de::DeserializeOwned;
use tutti_nodes_instrument::{
    EffectSettings, InstrumentConfig, LadderFilter, LadderSaturation, LadderType, LfoShape,
    NoiseColour, SvfResponse, Unison, Wave,
};
use tutti_ump::Group;
use tutti_ump::midi1::MidiChannel;
use tutti_units::{Feedback, Hz, Seconds};
use tutti_universal_sysex::tuning::KeyTable;

/// `value` writes `json`, and `json` reads back as `value`.
fn saves_as<T: Serialize + DeserializeOwned + PartialEq + Debug>(value: &T, json: &str) {
    assert_eq!(serde_json::to_string(value).unwrap(), json);
    assert_eq!(&serde_json::from_str::<T>(json).unwrap(), value);
}

#[test]
fn each_choice_saves_by_name() {
    saves_as(
        &[Wave::Saw, Wave::Pulse, Wave::Triangle, Wave::Sine],
        r#"["Saw","Pulse","Triangle","Sine"]"#,
    );
    saves_as(
        &[LfoShape::Sine, LfoShape::Triangle],
        r#"["Sine","Triangle"]"#,
    );
    saves_as(
        &[
            SvfResponse::LowPass,
            SvfResponse::HighPass,
            SvfResponse::BandPass,
            SvfResponse::Notch,
        ],
        r#"["LowPass","HighPass","BandPass","Notch"]"#,
    );
}

#[test]
fn a_ladder_filter_saves_its_tap_and_saturation() {
    let json = r#"{"ladder_type":"LP12","saturation":"PerStage"}"#;
    let filter = LadderFilter {
        ladder_type: LadderType::LP12,
        saturation: LadderSaturation::PerStage,
    };
    assert_eq!(serde_json::to_string(&filter).unwrap(), json);
    let read: LadderFilter = serde_json::from_str(json).unwrap();
    assert_eq!(read.ladder_type, filter.ladder_type);
    assert_eq!(read.saturation, filter.saturation);

    let empty: LadderFilter = serde_json::from_str("{}").unwrap();
    assert_eq!(empty.ladder_type, LadderFilter::default().ladder_type);
    assert_eq!(empty.saturation, LadderFilter::default().saturation);
}

#[test]
fn the_choices_of_the_crates_below_save() {
    fn saves<T: Serialize + DeserializeOwned>() {}
    saves::<NoiseColour>();
    saves::<Unison>();
}

/// What is left out of a saved config is its default, and what is saved reads back.
#[test]
fn an_instrument_config_saves_by_field_name() {
    let read: InstrumentConfig = serde_json::from_str(r#"{"group":1,"channel":2}"#).unwrap();
    let mut want = InstrumentConfig {
        group: Group::new(1).unwrap(),
        channel: Some(MidiChannel::new(2).unwrap()),
        ..InstrumentConfig::default()
    };
    assert_eq!(read, want);

    want.tuning = Some(KeyTable::equal_temperament());
    let json = serde_json::to_string(&want).unwrap();
    for name in ["voices", "group", "channel", "tuning"] {
        assert!(json.contains(&format!("\"{name}\":")), "{json}");
    }
    assert_eq!(
        serde_json::from_str::<InstrumentConfig>(&json).unwrap(),
        want
    );
}

#[test]
fn effect_settings_save_by_name_and_read_back() {
    let settings = EffectSettings {
        reverb_time: Seconds::new(2.5),
        chorus_rate: Hz::new(0.5),
        chorus_depth: Seconds::new(0.25),
        chorus_feedback: Feedback::new(0.5).unwrap(),
    };
    let json = r#"{"reverb_time":2.5,"chorus_rate":0.5,"chorus_depth":0.25,"chorus_feedback":0.5}"#;
    assert_eq!(serde_json::to_string(&settings).unwrap(), json);
    assert_eq!(
        serde_json::from_str::<EffectSettings>(json).unwrap(),
        settings
    );
    // A feedback of 1 would sound for ever.
    let bad = json.replace(r#""chorus_feedback":0.5"#, r#""chorus_feedback":1.0"#);
    let read = serde_json::from_str::<EffectSettings>(&bad);
    assert!(read.is_err(), "{bad} reads as {read:?}");
}
