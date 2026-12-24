#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod controllers_to_cv;
mod note_to_cv;
mod poly_to_cv;
mod voice;

pub use controllers_to_cv::{ControllersToCv, Signal, SignalError};
pub use note_to_cv::NoteToCv;
pub use poly_to_cv::{MAX_VOICES, PolyToCv, TooManyVoices};
