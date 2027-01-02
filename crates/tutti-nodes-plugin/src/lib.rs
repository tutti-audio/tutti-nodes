//! Plays a CLAP, VST 3 or Audio Unit plugin in an audio graph.
//!
//! A *plugin* is an effect or an instrument made by someone else, which your program loads while it
//! runs. It lives in a [`PluginSlot`](tutti_plugin_slot::PluginSlot), which loads, saves, replaces
//! and restarts it. A [`PluginNode`] is the slot's place in an audio graph from the crate
//! `tutti-graph`: it hands the graph's audio, events and transport to the plugin.
//!
//! A browser runs no plugins, so on `wasm` this crate is empty.
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![cfg(not(target_family = "wasm"))]

mod block;
mod dry;
mod events_in;
mod events_out;
mod knobs;
mod losses;
mod node;
mod record;
mod rest;
mod song;

pub use losses::PluginNodeLosses;
pub use node::{PluginNode, PluginNodeConfig, PluginNodeControls, PluginNodeError};
/// The sample types a node is made over, re-exported.
pub use tutti_buffers;
pub use tutti_graph_node;
/// The transport a synced node follows, re-exported.
pub use tutti_graph_transport;
pub use tutti_graph_transport::{TransportPublisher, TransportRateError, TransportSource};
pub use tutti_param;
pub use tutti_plugin_slot;
pub use tutti_plugin_types;
/// The counters the audio thread writes and your program reads, re-exported.
pub use tutti_rt_metrics;
pub use tutti_timeline;
pub use tutti_ump;
pub use tutti_units;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
