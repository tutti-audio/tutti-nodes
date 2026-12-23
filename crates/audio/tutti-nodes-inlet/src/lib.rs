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

// An app moves a writer to its producer thread and reads the counts from any thread.
const _: () = {
    const fn crosses_threads<T: Send>() {}
    const fn shared_between_threads<T: Send + Sync>() {}
    crosses_threads::<InletWriter<f32>>();
    crosses_threads::<InletWriter<f64>>();
    crosses_threads::<EventInletWriter>();
    shared_between_threads::<FollowReadings>();
};

// An app compares what `prepare` refused and keys a set or a map with it.
const _: () = {
    const fn compared_and_hashed<T: Eq + core::hash::Hash>() {}
    compared_and_hashed::<InletError>();
};
