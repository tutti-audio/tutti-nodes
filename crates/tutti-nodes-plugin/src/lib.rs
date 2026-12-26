//! A node that runs a CLAP, VST 3 or Audio Unit plugin.
#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
// A browser runs no plugins: the crate is empty there.
#![cfg(not(target_family = "wasm"))]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-plugin needs native 64-bit atomics: it runs a plugin in a graph and \
     counts what it loses for other threads. There is no pure form of it."
);

mod block;
mod controls;
mod events_in;
mod events_out;
mod hosted;
mod node;
mod param;
mod rest;
mod song;

pub use controls::{PluginControls, PluginReadings};
pub use hosted::Hosted;
pub use node::{AddControlError, PluginNode};

/// The cell a node reads its transport from.
pub use arc_lend::Publisher;
/// Why `prepare` refuses a synced node's transport.
pub use tutti_nodes_control::{TransportRateError, TransportSource};
/// Loads the plugins this crate's nodes run.
pub use tutti_plugin;
/// The playback state a node tells its plugin.
pub use tutti_timeline;
