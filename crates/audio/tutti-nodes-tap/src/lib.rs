#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-tap needs native 64-bit atomics: it hands audio and events to another \
     thread. There is no pure form of it: code on one thread reads its tutti-buffers \
     views itself."
);

mod audio;
mod event;
mod handoff;
mod pull;

pub use audio::{AudioTap, AudioTapReader, MARKS, Span};
pub use event::{EventTap, EventTapReader, TapEvent};
pub use pull::Pull;

// An app moves a reader to the thread that drains it.
const _: () = {
    const fn crosses_threads<T: Send>() {}
    crosses_threads::<AudioTapReader<f32>>();
    crosses_threads::<AudioTapReader<f64>>();
    crosses_threads::<EventTapReader>();
};
