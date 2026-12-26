//! What the `serde` feature saves of a synced sweep and of the sweep below it: the JSON that pins its names.

#![cfg(feature = "serde")]

use core::fmt::Debug;

use serde::Serialize;
use serde::de::DeserializeOwned;
use tutti_nodes_delay::SyncedSweep;
use tutti_units::{Feedback, Seconds};

/// `value` writes `json`, and `json` reads back as `value`.
fn saves_as<T: Serialize + DeserializeOwned + PartialEq + Debug>(value: &T, json: &str) {
    assert_eq!(serde_json::to_string(value).unwrap(), json);
    assert_eq!(&serde_json::from_str::<T>(json).unwrap(), value);
}

#[test]
fn a_synced_sweep_saves_by_name_and_a_bad_feedback_is_refused() {
    saves_as(
        &SyncedSweep {
            centre: Seconds::new(0.5),
            depth: Seconds::new(0.25),
            feedback: Feedback::new(0.5).unwrap(),
        },
        r#"{"centre":0.5,"depth":0.25,"feedback":0.5}"#,
    );
    let bad = r#"{"centre":0.5,"depth":0.25,"feedback":2.0}"#;
    assert!(serde_json::from_str::<SyncedSweep>(bad).is_err());
}
