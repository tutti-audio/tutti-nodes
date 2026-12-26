//! What the `serde` feature saves of the bandwidth of the following loop, which reads back through its own check.

#![cfg(feature = "serde")]

use core::fmt::Debug;

use serde::Serialize;
use serde::de::DeserializeOwned;
use tutti_nodes_inlet::LoopBandwidth;
use tutti_units::Hz;

/// `value` writes `json`, and `json` reads back as `value`.
fn saves_as<T: Serialize + DeserializeOwned + PartialEq + Debug>(value: &T, json: &str) {
    assert_eq!(serde_json::to_string(value).unwrap(), json);
    assert_eq!(&serde_json::from_str::<T>(json).unwrap(), value);
}

#[test]
fn a_loop_bandwidth_saves_as_its_hertz() {
    saves_as(&LoopBandwidth::new(Hz::new(0.25)).unwrap(), "0.25");
    for bad in ["0.0", "2.0"] {
        assert!(serde_json::from_str::<LoopBandwidth>(bad).is_err(), "{bad}");
    }
}
