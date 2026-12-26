//! What the `serde` feature saves of its own choices: the JSON that pins their names, and what reads back.

#![cfg(feature = "serde")]

use core::fmt::Debug;

use serde::Serialize;
use serde::de::DeserializeOwned;
use tutti_nodes_cv::Signal;
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_ump::midi2::RegisteredPerNoteController;

/// `value` writes `json`, and `json` reads back as `value`.
fn saves_as<T: Serialize + DeserializeOwned + PartialEq + Debug>(value: &T, json: &str) {
    assert_eq!(serde_json::to_string(value).unwrap(), json);
    assert_eq!(&serde_json::from_str::<T>(json).unwrap(), value);
}

#[test]
fn each_signal_saves_by_name_and_a_bad_controller_is_refused() {
    saves_as(
        &[
            Signal::Controller(ControllerNumber::new(74).unwrap()),
            Signal::PitchBend,
            Signal::ChannelPressure,
            Signal::NotePressure,
            Signal::NoteController(RegisteredPerNoteController::Pan),
            Signal::NoteAssignable(3),
        ],
        concat!(
            r#"[{"Controller":74},"PitchBend","ChannelPressure","NotePressure","#,
            r#"{"NoteController":"Pan"},{"NoteAssignable":3}]"#,
        ),
    );
    assert!(serde_json::from_str::<Signal>(r#"{"Controller":128}"#).is_err());
}
