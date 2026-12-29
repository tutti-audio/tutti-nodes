//! Runs a CLAP, VST 3 or Audio Unit plugin in an audio graph.
//!
//! A *plugin* is an effect or an instrument made by someone else, which your program loads while it
//! runs. An audio graph, from the crate `tutti-graph`, is made of *nodes* joined by wires.
//!
//! A [`HostedPlugin`] is the plugin, as one value: it is loaded, ready to play, and has the
//! plugin's parameters, its state and its window. A [`PluginNode`], made by
//! [`HostedPlugin::node`], is its place in a graph. Replace the node as often as you like: the
//! plugin goes on.
//!
//! # Examples
//!
//! Load a synthesizer plugin in a server, send it to a speaker, and let a slow wave turn one of
//! its knobs:
//!
//! ```no_run
//! use std::thread;
//! use std::time::Duration;
//! use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire, WorkQueue};
//! use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
//! use tutti_nodes_plugin::tutti_graph_node::RenderConfig;
//! use tutti_nodes_plugin::tutti_plugin::{ChildProgram, Host};
//! use tutti_nodes_plugin::tutti_timeline::Transport;
//! use tutti_nodes_plugin::tutti_timeline::tutti_tempo::TempoMap;
//! use tutti_nodes_plugin::tutti_units::{Amplitude, Bpm, Hz};
//! use tutti_nodes_plugin::{HostedConfig, HostedPlugin, PluginNodeConfig, PluginSettings};
//! use tutti_nodes_plugin::TransportPublisher;
//!
//! fn play(program: ChildProgram) -> Result<(), Box<dyn std::error::Error>> {
//!     let config = RenderConfig::default(); // as the graph: 48 kHz, blocks of 512
//!     let parts = Graph::<f32>::builder().build()?;
//!     let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//!     // Load the plugin. Its work goes on a queue: serve that on a thread of its own. A queue
//!     // made by itself lives as long as the plugin does, where a graph's closes with its graph.
//!     let queue = WorkQueue::new();
//!     let work = queue.clone();
//!     thread::spawn(move || work.run(|failure| eprintln!("{}", failure.error())));
//!     // It runs in a process of its own: hand `load` a `Server` instead to share one.
//!     let host = Host::new("my app", "1.0");
//!     let (plugin, mut events) = HostedPlugin::<f32>::load(
//!         &program,
//!         "Synth.clap",
//!         &host,
//!         HostedConfig::new(&config),
//!         PluginSettings::new(),
//!         &queue,
//!     )
//!     .wait()?;
//!
//!     // Its parameters are values found by name, and saved and shown like those of any node.
//!     let cutoff = plugin.controls().find("Cutoff").ok_or("no such parameter")?;
//!     cutoff.store(tutti_nodes_plugin::tutti_units::Normalized::new(0.5).ok_or("a value")?);
//!     let knob = plugin.controls().find_id("Cutoff").ok_or("no such parameter")?;
//!
//!     // Make a node. A plugin is told the tempo and the position of the song.
//!     let transport = TransportPublisher::new(Transport::new(
//!         TempoMap::constant(Bpm::new(120.0).ok_or("a tempo")?),
//!         Default::default(),
//!         config.sample_rate(),
//!         config.max_block().samples(),
//!     ));
//!     let node = plugin.node(PluginNodeConfig::new(&transport).with_control_input(knob))?;
//!     let knob_input = node.control_input(knob).ok_or("asked for above")?;
//!
//!     // Add it, a slow wave and a speaker to the graph, and wire them.
//!     let (lfo, _) = Oscillator::<f32>::new(
//!         OscillatorWave::Sine,
//!         Hz::new(0.5),
//!         Amplitude::new(0.2).ok_or("an amplitude")?,
//!     );
//!     let [lfo_key, plugin_key, speaker] = [1, 2, 3].map(NodeKey::new);
//!     let [lfo_out] = graph.add(lfo_key, lfo)?.audio_outputs().indices()?;
//!     graph.add(plugin_key, node)?;
//!     graph.add_output(speaker, ChannelMap::STEREO)?;
//!     graph.connect(Wire::audio(
//!         Port::new(lfo_key, lfo_out),
//!         Port::new(plugin_key, knob_input),
//!     ))?;
//!     graph.connect_audio(plugin_key, speaker)?;
//!     graph.commit()?;
//!
//!     let audio = thread::spawn(move || {
//!         renderer.render(Samples::new(48_000), |_, _, _planes| { /* play them */ });
//!     });
//!     // While it plays, read what happens to the plugin, such as that its server ended.
//!     while !audio.is_finished() {
//!         while let Some(event) = events.try_next() {
//!             println!("{event:?}");
//!         }
//!         thread::sleep(Duration::from_millis(10));
//!     }
//!     audio.join().map_err(|_| "the audio thread panicked")?;
//!
//!     // The events end when the plugin closes: when its handle and its node are gone.
//!     drop(plugin);
//!     drop(graph);
//!     for event in events {
//!         println!("{event:?}");
//!     }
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
//! - To run a plugin in a process of its own, so that a crash does not take your program down, use
//!   [`HostedPlugin::load`].
//! - To run it inside your own process, use [`HostedPlugin::load_in_process`].
//! - To run several plugins in one process, which then end together, start a
//!   [`Server`](tutti_plugin::server::Server) and hand it to [`HostedPlugin::load`].
//! - To open a project whose plugin cannot be loaded, use a
//!   [placeholder](HostedPlugin::placeholder), which keeps its wires and what was saved of it.
//! - To open a project's plugin again, use [`HostedPlugin::load_saved`].
//! - To read and write its parameters, use [`HostedPlugin::controls`].
//! - To move a parameter with a signal, use [`PluginNodeConfig::with_control_input`].
//! - To keep it with your project, use [`HostedPlugin::save`] and [`HostedPlugin::restore`].
//! - To export while it plays, [save](HostedPlugin::save) it and load that
//!   [a second time](HostedPlugin::load_saved), with
//!   [`ProcessMode::Offline`](tutti_plugin::ProcessMode) in the config and, for a plugin in a
//!   server, a server of its own.
//! - To set a plugin up before it is activated, such as to use [ARA](#ara), load it yourself and
//!   hand it to [`HostedPlugin::from_plugin`].
//! - To choose its audio ports, such as to switch a sidechain on, use
//!   [`HostedPlugin::select_port_config`] or [`HostedPlugin::set_layout`].
//! - To bring back a plugin whose server ended, use [`HostedPlugin::reload`].
//! - To see what was lost, read [`PluginLosses`].
//!
//! # When the plugin changes
//!
//! Some changes, such as a new latency (a delay the plugin adds), need the plugin deactivated and
//! activated again. That is done by itself. The node plays on where the latency and the ports
//! are as they were. Where they are not, it is silent and [`PluginEvent::NeedsNewNode`] says so:
//! replace it with a new one from [`HostedPlugin::node`].
//!
//! # ARA
//!
//! With ARA, a plugin such as a pitch editor reads and edits your project's audio. Turn on the
//! feature `ara`, which is `tutti-plugin`'s. You describe the song in a *document*, and connect the
//! plugin to it before it is activated:
//!
//! 1. Load the plugin yourself: [`Server::load`](tutti_plugin::server::Server::load), or in your
//!    own process [`Plugin::load`](tutti_plugin::in_process::Plugin::load).
//! 2. Make a document from the plugin's factory, bind the plugin to it, and give its playback
//!    renderer the regions it plays, as
//!    the docs of `tutti_plugin::server::ara` describe.
//! 3. Hand it over: [`HostedPlugin::from_plugin`], or
//!    [`from_plugin_in_process`](HostedPlugin::from_plugin_in_process).
//!
//! ```no_run
//! # #[cfg(feature = "ara")]
//! # mod example {
//! use std::time::Duration;
//! use tutti_graph::WorkQueue;
//! use tutti_nodes_plugin::{HostedConfig, HostedPlugin, PluginEvents, PluginSettings};
//! use tutti_nodes_plugin::tutti_graph_node::RenderConfig;
//! use tutti_nodes_plugin::tutti_plugin::Host;
//! use tutti_nodes_plugin::tutti_plugin::ara::{PlaybackRegionId, Roles};
//! use tutti_nodes_plugin::tutti_plugin::server::Server;
//! use tutti_nodes_plugin::tutti_plugin::server::ara::{DocumentController, ExtensionInstance};
//!
//! /// `document` has `region` in it, and is of `server`. Keep the `ExtensionInstance` as long as
//! /// the plugin plays.
//! pub fn play_region(
//!     server: &Server,
//!     queue: &WorkQueue,
//!     document: &DocumentController,
//!     region: PlaybackRegionId,
//! ) -> Result<(HostedPlugin, PluginEvents, ExtensionInstance), Box<dyn std::error::Error>> {
//!     let limit = Duration::from_secs(10);
//!     let (mut loaded, reports) = server
//!         .load("PitchEditor.clap", &Host::new("my app", "1.0"))
//!         .wait_timeout(limit)?;
//!     let renderer = Roles::PLAYBACK_RENDERER;
//!     let mut bound = loaded
//!         .bind_ara(document, renderer, renderer)
//!         .wait_timeout(limit)?;
//!     loaded
//!         .ara_playback_renderer(&mut bound)?
//!         .add_region(region)
//!         .wait_timeout(limit)?;
//!     let config = HostedConfig::new(&RenderConfig::default());
//!     let settings = PluginSettings::new();
//!     let (plugin, events) =
//!         HostedPlugin::<f32>::from_plugin(loaded, reports, config, settings, queue).wait()?;
//!     Ok((plugin, events, bound))
//! }
//! # }
//! # fn main() {}
//! ```
//!
//! What this means for the plugin from then on:
//!
//! - It stays bound when it is activated again, such as for a new latency or other ports.
//! - Which regions it renders cannot be changed any more: the playback renderer needs the plugin
//!   itself, which the [`HostedPlugin`] now has. What is in the regions you edit in the document as
//!   before.
//! - [`reload`](HostedPlugin::reload) answers with an error, as another instance would not be
//!   bound. For an export, load a second plugin, bind it, and hand it over with
//!   [`ProcessMode::Offline`](tutti_plugin::ProcessMode) in its [`HostedConfig`].
//! - [`save`](HostedPlugin::save) and [`restore`](HostedPlugin::restore) are about the plugin's
//!   own state. The document you store with its `DocumentController`, beside your project.
//! - What [`save`](HostedPlugin::save) returns has no [path](SavedPlugin::path), as a plugin
//!   does not say which file it came from, so [`load_saved`](HostedPlugin::load_saved) cannot
//!   load a CLAP or VST 3 plugin from it. Keep the path yourself. To open the project again,
//!   load and bind the plugin as above, hand it over with `saved.settings`, and
//!   [`restore`](HostedPlugin::restore) what was saved.
//! - Drop every handle and every node of the [`HostedPlugin`] before you take the document apart.
//!
//! # Playing the song
//!
//! A *transport* says whether the song plays, where it is and how fast. You change it through a
//! [`TransportPublisher`]. To line up nodes with different latencies, the graph renders some of
//! them ahead, so commit each change of the graph with
//! [`change_latency`](TransportPublisher::change_latency), and give each command the frames
//! rendered.
//!
//! Call [`advance`](TransportPublisher::advance) now and then. It ends the commands that are done
//! and makes room for new ones:
//!
//! ```
//! use tutti_nodes_plugin::TransportPublisher;
//! use tutti_nodes_plugin::tutti_timeline::{At, Command, CommandError};
//! use tutti_nodes_plugin::tutti_units::{Frame, Samples};
//!
//! /// `rendered` is the count of frames the graph has rendered, and `spare` is what the audio
//! /// thread may render before it sees the change: a block or two.
//! fn play(
//!     transport: &mut TransportPublisher,
//!     rendered: Frame,
//!     spare: Samples,
//! ) -> Result<(), CommandError> {
//!     transport.command(Command::Play { at: At::NextBlock }, rendered + spare)?;
//!     Ok(())
//! }
//!
//! /// Call this now and then, such as once a frame of your window.
//! fn update(transport: &mut TransportPublisher, rendered: Frame) {
//!     transport.advance(rendered);
//! }
//! ```
//!
//! Every node then starts on the same frame. If a command comes too late, a node that was already
//! past the frame joins in as soon as it can, and counts it in
//! [`transport_losses`](PluginLosses::transport).
//!
//! # Platform support
//!
//! The crate needs the standard library and 64-bit atomics. A browser runs no plugins: on
//! `wasm32` the crate has [`SavedPlugin`] and what is in it and nothing else, not the
//! placeholder: an app there keeps each as it was read and writes it back with the project, so that
//! a project edited in a browser loses no plugin. Audio Units run on macOS only.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-plugin needs native 64-bit atomics: it runs a plugin in a graph and \
     counts what it loses for other threads. There is no pure form of it."
);

/// The atomics [`node_rights`] is built with.
#[cfg(not(target_family = "wasm"))]
mod atomic {
    pub(crate) use std::sync::atomic::{AtomicU64, Ordering};
}
#[cfg(not(target_family = "wasm"))]
mod block;
#[cfg(not(target_family = "wasm"))]
mod events;
#[cfg(not(target_family = "wasm"))]
mod events_in;
#[cfg(not(target_family = "wasm"))]
mod events_out;
#[cfg(not(target_family = "wasm"))]
mod follow;
#[cfg(not(target_family = "wasm"))]
mod hosted;
#[cfg(not(target_family = "wasm"))]
mod hosting;
#[cfg(not(target_family = "wasm"))]
mod in_process;
#[cfg(not(target_family = "wasm"))]
mod in_server;
#[cfg(not(target_family = "wasm"))]
mod losses;
#[cfg(not(target_family = "wasm"))]
mod node;
#[cfg(not(target_family = "wasm"))]
mod node_rights;
#[cfg(not(target_family = "wasm"))]
mod param;
#[cfg(not(target_family = "wasm"))]
mod params;
#[cfg(not(target_family = "wasm"))]
mod placeholder;
#[cfg(not(target_family = "wasm"))]
mod plugin;
#[cfg(not(target_family = "wasm"))]
mod port_choice;
#[cfg(not(target_family = "wasm"))]
mod process;
#[cfg(not(target_family = "wasm"))]
mod processor;
#[cfg(not(target_family = "wasm"))]
mod rest;
mod saved;
#[cfg(not(target_family = "wasm"))]
mod shared_plugin;
#[cfg(not(target_family = "wasm"))]
mod song;

#[cfg(not(target_family = "wasm"))]
pub use events::{NewerWrites, PluginEvent, PluginEvents, PluginEventsIter};
#[cfg(not(target_family = "wasm"))]
pub use hosting::{Hosting, InProcess, InServer};
#[cfg(not(target_family = "wasm"))]
pub use in_server::PluginEditor;
#[cfg(not(target_family = "wasm"))]
pub use losses::PluginLosses;
#[cfg(not(target_family = "wasm"))]
pub use node::{NodeError, PluginNode, PluginNodeConfig};
#[cfg(not(target_family = "wasm"))]
pub use params::PluginControls;
#[cfg(not(target_family = "wasm"))]
pub use plugin::{HostedConfig, HostedPlugin, PluginInstanceId, PluginState};
#[cfg(not(target_family = "wasm"))]
pub use process::PluginProcess;
pub use saved::{PluginSettings, SavedParameter, SavedPlugin};

/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
#[cfg(not(target_family = "wasm"))]
pub use tutti_buffers;
/// The audio graph, whose [`WorkQueue`](tutti_graph::WorkQueue) runs the background work of a
/// plugin in a server, re-exported.
#[cfg(not(target_family = "wasm"))]
pub use tutti_graph;
/// The control inputs of a node, re-exported.
#[cfg(not(target_family = "wasm"))]
pub use tutti_graph_controls;
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
#[cfg(not(target_family = "wasm"))]
pub use tutti_graph_node;
/// The transport a synced node follows, re-exported.
#[cfg(not(target_family = "wasm"))]
pub use tutti_graph_transport;
/// Plays, stops and moves through the song the synced nodes follow.
#[cfg(not(target_family = "wasm"))]
pub use tutti_graph_transport::TransportPublisher;
/// Why `prepare` refuses a synced node's transport.
#[cfg(not(target_family = "wasm"))]
pub use tutti_graph_transport::{TransportRateError, TransportSource};
/// The parameter values behind the knobs of a node, re-exported.
pub use tutti_param;
/// Loads the plugins this crate's nodes run.
#[cfg(not(target_family = "wasm"))]
pub use tutti_plugin;
/// The ids, states and ports of a plugin, re-exported.
pub use tutti_plugin_types;
/// The counters the audio thread writes and your program reads, re-exported.
#[cfg(not(target_family = "wasm"))]
pub use tutti_rt_metrics;
/// The playback state a node tells its plugin.
#[cfg(not(target_family = "wasm"))]
pub use tutti_timeline;
/// Universal MIDI Packets and the channel and note numbers in them, re-exported.
pub use tutti_ump;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
