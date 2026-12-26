//! Runs a CLAP, VST 3 or Audio Unit plugin as a node of an audio graph.
//!
//! A *plugin* is an effect or an instrument made by someone else, which your program loads while it
//! runs. An audio graph, from the crate `tutti-graph`, is made of *nodes* joined by wires. A node
//! makes or changes sound. [`PluginNode`] is the node that runs a plugin loaded with
//! `tutti-plugin`.
//!
//! # Examples
//!
//! Load a synthesizer plugin, send it to a speaker, and let a slow wave turn one of its knobs:
//!
//! ```no_run
//! use std::thread;
//! use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
//! use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
//! use tutti_nodes_plugin::tutti_graph_node::RenderConfig;
//! use tutti_nodes_plugin::tutti_plugin::in_process::Plugin;
//! use tutti_nodes_plugin::tutti_plugin::param::Param;
//! use tutti_nodes_plugin::tutti_plugin::{Host, Layout, MainThreadMarker, Setup};
//! use tutti_nodes_plugin::tutti_timeline::Transport;
//! use tutti_nodes_plugin::tutti_timeline::tutti_tempo::TempoMap;
//! use tutti_nodes_plugin::tutti_units::{Amplitude, Bpm, Hz};
//! use tutti_nodes_plugin::{PluginNode, Publisher};
//!
//! fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     let config = RenderConfig::default(); // as the graph: 48 kHz, blocks of 512
//!     let parts = Graph::<f32>::builder().build()?;
//!     let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//!     // Load the plugin, on the main thread.
//!     let main_thread = MainThreadMarker::new().ok_or("not on the main thread")?;
//!     let host = Host::new("my app", "1.0");
//!     // A CLAP or VST 3 plugin is there at once. An Audio Unit comes later: ask again
//!     // when your event loop has run.
//!     let mut plugin = Plugin::load("Synth.clap", &host, main_thread).try_recv()?;
//!     let knob = plugin.params()?.remove(0)?.id(); // its first parameter
//!     let value = Param::new(plugin.value(knob)?);
//!
//!     // Activate it: it now has a controller, for this thread, and a processor, for the node.
//!     let layout = Layout::default_for(&plugin.ports()?);
//!     let setup = Setup::new(config.sample_rate(), config.max_block(), layout);
//!     let (mut controller, processor) = plugin.activate::<f32>(setup.clone())?;
//!
//!     // Make the node. A plugin is told the tempo and the position of the song.
//!     let transport = Publisher::new(Transport::new(
//!         TempoMap::constant(Bpm::new(120.0).ok_or("a tempo")?),
//!         Default::default(),
//!         config.sample_rate(),
//!         config.max_block().samples(),
//!     ));
//!     let (mut node, mut controls) = PluginNode::new(processor, &controller, &setup, &transport);
//!     let knob_input = node.add_control(knob, &value)?;
//!
//!     // Add it, a slow wave and a speaker to the graph, and wire them.
//!     let (lfo, _) = Oscillator::<f32>::new(
//!         OscillatorWave::Sine,
//!         Hz::new(0.5),
//!         Amplitude::new(0.2).ok_or("an amplitude")?,
//!     );
//!     let (lfo_key, plugin_key) = (NodeKey::new(1), NodeKey::new(2));
//!     let [lfo_out] = graph.add(lfo_key, lfo)?.audio_outputs().indices()?;
//!     let [plugin_out] = graph.add(plugin_key, node)?.audio_outputs().indices()?;
//!     let speaker = graph.add_output(NodeKey::new(3), ChannelMap::STEREO)?;
//!     graph.connect(Wire::audio(
//!         Port::new(lfo_key, lfo_out),
//!         Port::new(plugin_key, knob_input),
//!     ))?;
//!     graph.connect(Wire::audio(Port::new(plugin_key, plugin_out), speaker))?;
//!     graph.commit()?;
//!
//!     // Render on another thread, never the one that loaded the plugin.
//!     let audio = thread::spawn(move || {
//!         renderer.render(Samples::new(48_000), |_, _, _planes| { /* play them */ });
//!     });
//!
//!     // On the main thread, pass the plugin's notices to the node now and then.
//!     for notice in controller.take_notices() {
//!         controls.notice(&notice);
//!     }
//!     audio.join().map_err(|_| "the audio thread panicked")?;
//!     Ok(())
//! }
//! ```
//!
//! This synthesizer has one stereo output and no audio input. An effect has audio inputs too, one
//! port for each of the plugin's, in the plugin's order. A plugin's MIDI goes in and out through
//! the node's event ports. See [`PluginNode`](PluginNode#ports).
//!
//! # What do you want to do?
//!
//! - To run a plugin inside your own process, use [`PluginNode::new`].
//! - To run it in a separate process, so that a crash does not take your program down, use
//!   [`PluginNode::in_server`].
//! - To move a parameter with a signal, use [`PluginNode::add_control`].
//! - To handle what the plugin asks of you, and to get it back, use [`PluginControls`].
//! - To see what was lost, read [`PluginReadings`].
//!
//! # When the plugin asks for a restart
//!
//! Some changes, such as a new latency (a delay the plugin adds), need the plugin deactivated and
//! activated again. `take_notices` then returns `Notice::Restart`.
//!
//! Remove the node from the graph and commit. Once the graph has dropped the node, you get the
//! plugin's processor back and can make a new node:
//!
//! ```no_run
//! use tutti_nodes_plugin::tutti_plugin::Setup;
//! use tutti_nodes_plugin::tutti_plugin::in_process::{Controller, Processor};
//! use tutti_nodes_plugin::tutti_timeline::Transport;
//! use tutti_nodes_plugin::{PluginControls, PluginNode, Publisher};
//!
//! type Made = (Controller, PluginNode<Processor<f32>>, PluginControls<Processor<f32>>);
//!
//! fn restart(
//!     controller: Controller,
//!     processor: Processor<f32>, // from `PluginControls::take_back`
//!     setup: &Setup,
//!     transport: &Publisher<Transport>,
//! ) -> Result<Made, Box<dyn std::error::Error>> {
//!     let stopped = controller.deactivate(processor)?;
//!     let (mut controller, processor) = stopped.plugin.activate::<f32>(setup.clone())?;
//!     // Values that were set but had not reached the plugin yet.
//!     for (id, value) in stopped.pending {
//!         controller.set(id, value)?;
//!     }
//!     let (node, controls) = PluginNode::new(processor, &controller, setup, transport);
//!     // Add the node to the graph, wire it as the old one was, and commit. The graph then
//!     // knows the new latency.
//!     Ok((controller, node, controls))
//! }
//! ```
//!
//! If the reasons contain `RestartReasons::RELOAD`, close the plugin and load it again instead.
//!
//! # Playing the song
//!
//! A *transport* says whether the song plays, where it is and how fast. To line up nodes with
//! different latencies, the graph renders some of them ahead. So give each transport command the
//! first frame that no node has rendered yet, and publish the result.
//!
//! Also tell the `Machine`, now and then, how far the graph has rendered. It then forgets the
//! commands that are done and has room for new ones:
//!
//! ```
//! use tutti_nodes_plugin::Publisher;
//! use tutti_nodes_plugin::tutti_timeline::{At, Command, CommandError, Machine, Transport};
//! use tutti_units::{Frame, Samples};
//!
//! /// `rendered` is the count of frames the graph has rendered, `latency` is
//! /// `Graph::output_latency`, and `spare` is what the audio thread may render before it sees
//! /// the change: a block or two.
//! fn play(
//!     machine: &mut Machine,
//!     transport: &Publisher<Transport>,
//!     rendered: Frame,
//!     latency: Samples,
//!     spare: Samples,
//! ) -> Result<(), CommandError> {
//!     let from = rendered + latency + spare;
//!     let queued = machine.command(Command::Play { at: At::NextBlock }, from)?;
//!     if let Some(changed) = queued.transport {
//!         transport.publish(changed.clone());
//!     }
//!     Ok(())
//! }
//!
//! /// Call this now and then, such as once a frame of your window.
//! fn update(machine: &mut Machine, transport: &Publisher<Transport>, rendered: Frame) {
//!     if let Some(changed) = machine.advance(rendered) {
//!         transport.publish(changed.clone());
//!     }
//! }
//! ```
//!
//! Every node then starts on the same frame. If you publish too late, a node that was already past
//! the frame joins in as soon as it can, and counts it in
//! [`transport_losses`](PluginReadings::transport_losses).
//!
//! # Platform support
//!
//! The crate needs the standard library and 64-bit atomics. A browser runs no plugins, so on
//! `wasm32` the crate is empty. Audio Units run on macOS only.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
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
/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
pub use tutti_graph_node;
/// The control inputs of a node and the transport it follows, re-exported.
pub use tutti_nodes_control;
/// Why `prepare` refuses a synced node's transport.
pub use tutti_nodes_control::{TransportRateError, TransportSource};
/// The parameter values behind the knobs of a node, re-exported.
pub use tutti_param;
/// Loads the plugins this crate's nodes run.
pub use tutti_plugin;
/// The counters the audio thread writes and your program reads, re-exported.
pub use tutti_rt_metrics;
/// The playback state a node tells its plugin.
pub use tutti_timeline;
/// Universal MIDI Packets and the channel and note numbers in them, re-exported.
pub use tutti_ump;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
