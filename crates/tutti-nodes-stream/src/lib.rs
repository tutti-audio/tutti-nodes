#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

mod convert;
mod error;
mod memory;
mod sink;
mod source;

pub use convert::{Conversion, DEFAULT_CHUNK, Resamplable};
pub use error::{Cause, ConversionError, ConversionFailure, RunError};
pub use memory::MemorySource;
pub use sink::ClipSink;
pub use source::ClipSource;
