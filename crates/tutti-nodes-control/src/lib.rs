//! Helpers for writing a graph node with knobs that your program and other signals can turn.
//!
//! An audio graph is made of *nodes* joined by wires. A node makes or changes sound, and the trait
//! you implement for one is in `tutti-graph-node`. A *control* is a setting of a node that can move
//! while it plays, such as the cutoff of a filter.
//!
//! With these helpers each control is two things at once:
//!
//! - a knob ([`Param`](tutti_param::Param)) that your program stores a value in, from any thread;
//! - a *control input*, a mono audio input whose signal is added to the knob's value.
//!
//! # Examples
//!
//! A node that puts out the value of its knob. In the graph, a second one is wired into the control
//! input of the first, so their values add:
//!
//! ```
//! use tutti_nodes_control::Offset;
//! use tutti_graph::{
//!     AudioOutput, ChannelMap, Declaration, Graph, Io, Node, NodeKey, Port, PrepareContext,
//!     PrepareError, Processor, Samples, Wire,
//! };
//! use tutti_nodes_control::tutti_param::Param;
//! use tutti_nodes_control::tutti_units::Gain;
//! use tutti_nodes_control::{Control, Ports};
//!
//! /// Puts out the level of its knob, moved by its control input.
//! struct Level(Param<Gain>);
//!
//! struct LevelProcessor {
//!     level: Control<Gain>,
//!     output: AudioOutput,
//! }
//!
//! impl Node<f32> for Level {
//!     fn prepare(
//!         &mut self,
//!         _: &mut PrepareContext<'_>,
//!     ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
//!         // `Ports` is a `Declaration` that also notes which knobs the node reads.
//!         let mut ports = Ports::new();
//!         // Adds the control input. The level stays from 0 to 1, whatever comes in.
//!         let range = Gain::new(0.0)..=Gain::new(1.0);
//!         let level = Control::declare(&mut ports, self.0.clone(), Offset::Linear, range);
//!         let output = ports.audio_output(ChannelMap::MONO);
//!         // Boxes the processor, and has a change of the knob wake it.
//!         Ok(ports.finish(LevelProcessor { level, output }))
//!     }
//! }
//!
//! impl Processor<f32> for LevelProcessor {
//!     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
//!         let (inputs, mut outputs) = io.audio();
//!         let mut output = outputs.get_mut(self.output);
//!         for (frame, sample) in output.plane_mut(0).iter_mut().enumerate() {
//!             // The knob, plus what the control input carries on this frame.
//!             *sample = self.level.value_at(&inputs, frame) as f32;
//!         }
//!     }
//! }
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! let (base, extra) = (Param::new(Gain::new(0.25)), Param::new(Gain::new(0.5)));
//! let (base_key, extra_key) = (NodeKey::new(1), NodeKey::new(2));
//! let ports = graph.add(base_key, Level(base.clone()))?;
//! let [control] = ports.audio_inputs().indices()?;
//! let [base_out] = ports.audio_outputs().indices()?;
//! let [extra_out] = graph.add(extra_key, Level(extra))?.audio_outputs().indices()?;
//! let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
//!
//! // The second node turns the first one's knob. Its own control input has no wire.
//! let wire = Wire::audio(Port::new(extra_key, extra_out), Port::new(base_key, control));
//! graph.connect(wire)?;
//! graph.connect(Wire::audio(Port::new(base_key, base_out), speaker))?;
//! graph.commit()?;
//!
//! let mut play = || {
//!     let mut last = 0.0;
//!     renderer.render(Samples::new(64), |_, _, planes| last = planes.plane(0)[63]);
//!     last
//! };
//! assert_eq!(play(), 0.75); // 0.25 from the knob and 0.5 from the wire
//!
//! // From any thread: turn the knob. The next block has the new value.
//! base.store(Gain::new(0.125));
//! assert_eq!(play(), 0.625);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Which type do you need?
//!
//! For a control:
//!
//! - [`Ports`]: build the node's declaration on it, then call [`Ports::finish`].
//! - [`Control`]: a number with a knob and a control input.
//! - [`Choice`]: a switch or a choice, which has a knob only.
//! - [`Grid`]: read the controls every few frames, when using a new value is costly.
//! - [`DesignedValues`]: redo that costly work only when a value moved.
//!
//! For a node that follows a song's tempo and position (a *transport*):
//!
//! - [`TransportPublisher`]: play, stop and move through the song from your program.
//! - [`TransportSource`]: where the transport comes from, your program or a plugin host.
//! - [`SyncedTransport`]: the transport as a node reads it.
//! - [`sync`]: the position of a wave or sweep that is either free or locked to the song.
//!
//! For what a node shares with your program:
//!
//! - [`Setting`]: a value that is more than a number, such as a table, which your program sets and
//!   can ask from when it is used.
//! - [`Published`]: a processor's side of it.
//! - [`running_gauge`]: say from which frame a change of your own is heard.
//! - [`PlaceSource`]: replace what the notes of an instrument sound while they play. The graph
//!   does the freeing as the node's background work, so your program only sets.
//! - [`Handoff`]: keep one value, such as a queue, across a node's restarts.
//!
//! # How a control moves
//!
//! The value of a control is the knob's value moved by the control input, then kept inside a range
//! that the node chooses. An input with nothing wired to it is silent and moves nothing. Several
//! wires into one control input add up.
//!
//! [`Offset`] says what "moved" means:
//!
//! | `Offset` | An input of 1.0 | Fits |
//! |---|---|---|
//! | `Linear` | adds 1 to the value | a mix, a pan, a time |
//! | `Octaves` | doubles the value | a frequency |
//! | `Decibels` | adds 1 dB to a gain | a gain |
//!
//! An input that is NaN or infinite moves nothing. The input runs at the audio rate, so a fast wave
//! wired to a frequency gives frequency modulation (FM).
//!
//! When a stored value is heard depends on how often the node reads. The node above reads on every
//! frame. For one that reads on a [`Grid`], see [`Grid::reads`].
//!
//! # Sleeping nodes
//!
//! A node may tell the graph it has nothing to do ("idle"), and is then not called. A node built
//! with [`Ports::finish`] is woken when one of its knobs changes. The crate `tutti-nodes-idle`
//! decides when a node may sleep.
//!
//! The crate needs the standard library and 64-bit atomics.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-control needs native 64-bit atomics: it is a graph node, whose controls \
     and readings cross threads. There is no pure form of a node: the signal processing \
     without the graph is in the tutti-dsp crates."
);

mod choice;
mod control;
mod designed_values;
mod grid;
mod handoff;
mod notifier_list;
mod places;
mod ports;
mod published;
mod running;
mod setting;
mod song_lock;
pub mod sync;
mod transport_publisher;
mod transport_source;

pub use choice::Choice;
pub use control::{Control, control_label};
pub use designed_values::DesignedValues;
pub use grid::{ControlInputs, Grid, GridCell, run_range};
pub use handoff::{Handoff, ProcessorAlive};
pub use places::{PlaceReader, PlaceSource, PlaceTable, ReaderInUse, Replacer, ReplacerWork};
pub use ports::Ports;
pub use published::{
    Published, SyncedTransport, TransportRateError, TransportReadings, transport_grid_cycles,
    transport_grid_position,
};
pub use running::{RunningReader, RunningWriter, running_gauge};
pub use setting::{SetError, Setting};
pub use song_lock::{SongLock, transport_runs_evenly};
pub use transport_publisher::{PublishedTransport, TransportPublisher};
pub use transport_source::{HostTransportWriter, TransportSource};
/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// How a control input changes a knob's value, re-exported.
pub use tutti_dsp_interpolation;
/// How a control input's signal is added to a knob.
pub use tutti_dsp_interpolation::Offset;
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
pub use tutti_graph_node;
/// The parameter values behind the knobs of a node, re-exported.
pub use tutti_param;
/// The counters the audio thread writes and your program reads, re-exported.
pub use tutti_rt_metrics;
/// The `Generation` that tells whether a change has reached the audio thread, re-exported.
pub use tutti_rt_seqlock;
/// The `SlotReceiver` through which a [`Handoff`] lends a value, re-exported.
pub use tutti_rt_slot;
/// The crate that describes a song's transport: tempo, meter and play position.
pub use tutti_timeline;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
