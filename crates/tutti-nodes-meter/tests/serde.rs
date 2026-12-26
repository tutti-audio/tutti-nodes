//! What the `serde` feature saves of its own choices: the JSON that pins their names, and what reads back.

#![cfg(feature = "serde")]

use core::fmt::Debug;

use serde::Serialize;
use serde::de::DeserializeOwned;
use tutti_nodes_meter::Level;

/// `value` writes `json`, and `json` reads back as `value`.
fn saves_as<T: Serialize + DeserializeOwned + PartialEq + Debug>(value: &T, json: &str) {
    assert_eq!(serde_json::to_string(value).unwrap(), json);
    assert_eq!(&serde_json::from_str::<T>(json).unwrap(), value);
}

#[test]
fn what_a_meter_reads_saves_by_name() {
    saves_as(&[Level::Peak, Level::Rms], r#"["Peak","Rms"]"#);
}
