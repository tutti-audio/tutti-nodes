#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-sfz needs native 64-bit atomics: it is a graph node, whose readings \
     cross threads. The pure form is tutti-sfz's selector and voice."
);

mod bus;
mod channel;
mod effects;
#[cfg(streams)]
mod feeder;
mod load;
mod node;
mod pool;
mod processor;
mod room;
mod stream;
mod tuning;
mod version;

pub use effects::{EffectBus, EffectPlan};
#[cfg(streams)]
pub use feeder::SfzFeeder;
pub use load::{LoadError, LoadSfz, LoadedSfz};
pub use node::{Outputs, SfzConfig, SfzHandle, SfzNode, SfzReadings};
pub use processor::{CUT_FADE, GAIN_RAMP, MAX_LEVEL};
pub use tutti_nodes_control::TransportSource;
#[cfg(streams)]
pub use tutti_nodes_stream::{Fault, FeedError, SourcePanicked, VoiceFilled};
pub use tutti_sfz::ControllerError;
#[cfg(streams)]
pub use tutti_sfz::{Lead, LeadError, OpenSampleError, SampleFileError, StreamSettings};
