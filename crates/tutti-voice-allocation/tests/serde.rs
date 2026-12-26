//! What the `serde` feature saves of a voice allocation's rules: the JSON that pins their names.

#![cfg(feature = "serde")]

use core::fmt::Debug;

use serde::Serialize;
use serde::de::DeserializeOwned;
use tutti_voice_allocation::{Mode, Order, Retrigger, Steal};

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
}
