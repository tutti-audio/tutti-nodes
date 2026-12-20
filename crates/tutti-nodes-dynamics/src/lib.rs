#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod compressor;

pub use compressor::{Compressor, CompressorControls, Key};
