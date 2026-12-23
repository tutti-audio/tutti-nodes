#![doc = include_str!("../README.md")]
//!
//! # Items
//!
//! - [`Transpose`]: every note moved by a number of semitones, its settings a
//!   [`Transposition`].
//! - [`NoteEffect`]: what such an effect is: a ledger and the map that is its settings.
//! - [`NoteLedger`] and [`NoteMap`]: what every effect that moves notes is built on. The map says
//!   where a channel and a note go; the ledger remembers where each sounding note went.
//! - [`Counts`]: what an effect refused, dropped or had to send late.

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

mod effect;
mod ledger;
mod transpose;

pub use effect::NoteEffect;
pub use ledger::{Counts, NoteLedger, NoteMap};
pub use transpose::{Transpose, Transposition};

// A node moves its effect to the thread that renders.
const _: () = {
    const fn shared_between_threads<T: Send + Sync>() {}
    shared_between_threads::<Transpose>();
};
