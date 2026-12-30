//! The background work that loads what a graph node's voices play.
//!
//! A *node* is a part of an audio graph that makes or changes sound. This crate has none. A node
//! that plays samples too long to keep in memory has them read a page at a time, off the audio
//! thread. [`tutti_stream`] does the reading, and this crate runs it as a node's background work:
//!
//! - [`VoiceReadingWork`] runs a [`VoiceFeeder`](tutti_stream::VoiceFeeder) for a node, after
//!   another work of the node's, and reports each file that fails once.
//! - [`VoiceReadingHandle`] is what the node's handle keeps of it: it asks for failed files again,
//!   and reads how much the pages take.
//! - [`take_unreported_error`] gives the same errors to a node that fills for itself, as one that
//!   renders offline does.
//!
//! `tutti-nodes-sfz` and `tutti-nodes-soundfont` are built on it. To read, convert or page audio
//! without a graph, use `tutti-stream`.
//!
//! See [`VoiceReadingWork`] for an example.
//!
//! # Types from other crates
//!
//! `tutti-stream`, whose feeder the work runs, and `tutti-graph-node`, whose work it is, are
//! re-exported at the root. Use them from there, and you need not add them to your `Cargo.toml` at
//! a matching version.
//!
//! The crate needs the standard library.
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

mod work;

pub use work::{VoiceReadingHandle, VoiceReadingWork, take_unreported_error};

/// What a node's background work is made of, which [`VoiceReadingWork`] is, re-exported.
pub use tutti_graph_node;
/// The feeder the work runs, and the source it reads, re-exported.
pub use tutti_stream;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
