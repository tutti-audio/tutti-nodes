#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-inlet needs native 64-bit atomics: it takes audio and events from \
     another thread. There is no pure form of it: code on one thread passes its \
     tutti-buffers views straight on."
);

mod controller;
mod error;
mod events;
mod follow;
mod inlet;
mod position;
mod ring;

pub use controller::{ClockRatio, FillController, LoopBandwidth};
pub use error::{InletError, PushError, WidthMismatch};
pub use events::{EventInlet, EventInletWriter};
pub use follow::{FollowReadings, FollowingInlet, OUTPUT_DELAY};
pub use inlet::Inlet;
pub use position::{InletPosition, InletPositions};
pub use ring::InletWriter;
/// [`Sample`](rubato::Sample), the second bound of a [`FollowingInlet`]'s float.
pub use rubato;

// An app moves a writer to its producer thread and reads the counts from any thread.
const _: () = {
    const fn crosses_threads<T: Send>() {}
    const fn shared_between_threads<T: Send + Sync>() {}
    crosses_threads::<InletWriter<f32>>();
    crosses_threads::<InletWriter<f64>>();
    crosses_threads::<EventInletWriter>();
    shared_between_threads::<FollowReadings>();
    shared_between_threads::<InletPositions>();
};

// An app compares what `prepare` refused and keys a set or a map with it.
const _: () = {
    const fn compared_and_hashed<T: Eq + core::hash::Hash>() {}
    compared_and_hashed::<InletError>();
};
