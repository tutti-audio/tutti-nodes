//! What the `serde` feature saves of how a response is run and taken: the JSON that pins its names, and what
//! reads back.

#![cfg(feature = "serde")]

use core::fmt::Debug;

use serde::Serialize;
use serde::de::DeserializeOwned;
use tutti_nodes_convolution::{Head, Partitioning, SwapSettings};
use tutti_units::{Samples, Seconds};

/// `value` writes `json`, and `json` reads back as `value`.
fn saves_as<T: Serialize + DeserializeOwned + PartialEq + Debug>(value: &T, json: &str) {
    assert_eq!(serde_json::to_string(value).unwrap(), json);
    assert_eq!(&serde_json::from_str::<T>(json).unwrap(), value);
}

#[test]
fn a_partitioning_and_a_swap_save_by_name() {
    saves_as(&[Head::Direct, Head::Latent], r#"["Direct","Latent"]"#);
    saves_as(
        &Partitioning {
            partition: Samples::new(128),
            head: Head::Latent,
        },
        r#"{"partition":128,"head":"Latent"}"#,
    );
    saves_as(
        &SwapSettings {
            longest: Samples::new(9),
            fade: Seconds::new(0.25),
        },
        r#"{"longest":9,"fade":0.25}"#,
    );
    let empty: Partitioning = serde_json::from_str("{}").unwrap();
    assert_eq!(empty, Partitioning::default());
    let empty: SwapSettings = serde_json::from_str("{}").unwrap();
    assert_eq!(empty, SwapSettings::default());
}
