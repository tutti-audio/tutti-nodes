//! What the `serde` feature saves of a subtractive synth's choices: the JSON that pins their
//! names.

#![cfg(feature = "serde")]

use core::fmt::Debug;

use serde::Serialize;
use serde::de::DeserializeOwned;
use tutti_nodes_instrument::{
    LadderFilter, LadderSaturation, LadderType, LfoShape, NoiseColour, SvfResponse, Unison, Wave,
};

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
