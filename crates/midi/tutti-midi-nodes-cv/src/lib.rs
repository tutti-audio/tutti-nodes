#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-midi-nodes-cv needs native 64-bit atomics: it is a graph node, whose controls \
     cross threads. The pure form of MIDI is tutti-midi-spec, whose messages and machines \
     need no atomics."
);

mod controllers_to_cv;
mod note_to_cv;
mod poly_to_cv;
mod voice;

pub use controllers_to_cv::{ControllersToCv, Signal, SignalError};
pub use note_to_cv::NoteToCv;
pub use poly_to_cv::{MAX_VOICES, PolyToCv, TooManyVoices};
