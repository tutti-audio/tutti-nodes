#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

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
