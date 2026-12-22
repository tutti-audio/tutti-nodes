#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod controller;
mod error;
mod events;
mod follow;
mod inlet;
mod ring;

pub use controller::{ClockRatio, FillController, LoopBandwidth};
pub use error::{InletError, PushError, WidthMismatch};
pub use events::{EventInlet, EventInletWriter};
pub use follow::{FollowReadings, FollowingInlet, OUTPUT_DELAY, Resamplable};
pub use inlet::Inlet;
pub use ring::InletWriter;
