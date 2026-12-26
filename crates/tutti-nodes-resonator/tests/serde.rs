//! What the `serde` feature saves of its own choices: the JSON that pins their names, and what reads back.

#![cfg(feature = "serde")]

use core::fmt::Debug;

use serde::Serialize;
use serde::de::DeserializeOwned;
use tutti_nodes_resonator::{Voice, Vowel};

/// `value` writes `json`, and `json` reads back as `value`.
fn saves_as<T: Serialize + DeserializeOwned + PartialEq + Debug>(value: &T, json: &str) {
    assert_eq!(serde_json::to_string(value).unwrap(), json);
    assert_eq!(&serde_json::from_str::<T>(json).unwrap(), value);
}

#[test]
fn each_voice_and_vowel_saves_by_name() {
    saves_as(
        &[
            Voice::Bass,
            Voice::Tenor,
            Voice::Countertenor,
            Voice::Alto,
            Voice::Soprano,
        ],
        r#"["Bass","Tenor","Countertenor","Alto","Soprano"]"#,
    );
    saves_as(
        &[Vowel::A, Vowel::E, Vowel::I, Vowel::O, Vowel::U],
        r#"["A","E","I","O","U"]"#,
    );
}

/// The settings types of the crates below that this one's API names: a feature that is not
/// forwarded to one fails to build here.
#[test]
fn the_settings_of_the_crates_below_save() {
    fn saves<T: serde::Serialize + serde::de::DeserializeOwned>() {}
    saves::<tutti_nodes_resonator::Mode>();
    saves::<tutti_nodes_resonator::ModeCount>();
}
