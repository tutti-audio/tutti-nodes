#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod node;
mod response;
mod swap;

pub use node::{Convolver, MatrixConvolver};
pub use response::{
    Head, ImpulseResponse, MatrixImpulseResponse, Partitioning, Response, ResponseError,
};
pub use swap::{Lent, PublishError, ResponseHandle, ResponseRunner, ResponseSlot, Swap};
pub use tutti_dsp_fir::{
    ConvolveError, FftFloat, MatrixResponseError, PartitionedResponseError, ResponseRefused,
};
