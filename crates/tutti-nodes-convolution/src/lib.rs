#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-convolution needs native 64-bit atomics: it is a graph node, whose \
     controls and readings cross threads. There is no pure form of a node: the signal \
     processing without the graph is in the tutti-dsp crates."
);

mod node;
mod response;
mod swap;

pub use node::{Convolver, MatrixConvolver};
pub use response::{
    Head, ImpulseResponse, MatrixImpulseResponse, Partitioning, Response, ResponseError,
};
pub use swap::{Lent, RefusedResponse, ResponseHandle, ResponseRunner, ResponseSlot, Swap};
pub use tutti_dsp_fir::{
    ConvolveError, FftFloat, MatrixResponseError, PartitionedResponseError, ResponseRefused,
};

// An app sets a response from a thread of its own.
const _: () = {
    const fn crosses_threads<T: Send>() {}
    crosses_threads::<ResponseHandle<ImpulseResponse<f32>>>();
    crosses_threads::<ResponseHandle<MatrixImpulseResponse<f64>>>();
};
