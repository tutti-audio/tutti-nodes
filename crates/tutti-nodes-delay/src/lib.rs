#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod feedback;

pub use feedback::{FeedbackDelay, FeedbackDelayControls, GRID};
