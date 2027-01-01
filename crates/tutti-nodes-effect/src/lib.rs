//! Effect nodes for an audio graph, written as three things: the controls, the state and the
//! sound.
//!
//! An *effect node* has one signal in and one out, perhaps a side chain, and controls that an app
//! writes while it plays. To write one you give:
//!
//! - a struct of [`Param`](tutti_param::Param)s, deriving [`EffectControls`]: its controls;
//! - a type implementing [`StatefulProcessor`]: what runs on from one block to the next, such as
//!   the last samples of a filter, or [`NoState`];
//! - a type implementing [`AudioEffect`]: the sound, on the audio thread;
//! - a type implementing [`AudioEffectNode`]: what the app has and puts in the graph.
//!
//! The node then has its ports, takes modulation, reads the controls every 16 frames, is skipped
//! while there is nothing to hear and is woken by a change. None of that is written by you.
//!
//! # Examples
//!
//! A whole node: a soft clipper with a drive control. It remembers nothing, so its state is
//! [`NoState`].
//!
//! ```
//! use tutti_nodes_effect::{
//!     AudioEffect, AudioEffectNode, EffectControls, NoState, BlockPart,
//!     tutti_buffers::{ChannelMap, Float},
//!     tutti_graph_node::{PrepareError, RenderConfig},
//! };
//! use tutti_param::{Controls, Param};
//! use tutti_units::Db;
//!
//! /// The controls. The app keeps a clone and writes to it.
//! #[derive(Clone, Controls, EffectControls)]
//! pub struct ClipperControls {
//!     // Modulation is added in decibels.
//!     #[control(Linear, Db::new(0.0)..=Db::new(36.0))]
//!     pub drive: Param<Db>,
//! }
//!
//! /// The node the app puts in the graph.
//! #[derive(AudioEffectNode)]
//! pub struct Clipper {
//!     controls: ClipperControls,
//! }
//!
//! /// The sound, on the audio thread.
//! pub struct Clipping {
//!     drive: f64,
//! }
//!
//! impl<F: Float> AudioEffect<F> for Clipping {
//!     type Controls = ClipperControls;
//!     type State = NoState;
//!
//!     fn set_controls(&mut self, _: &mut NoState, values: &ClipperControlsValues) {
//!         self.drive = values.drive.to_amplitude().get();
//!     }
//!
//!     fn process(&mut self, _: &mut NoState, part: BlockPart<'_, '_, '_, F, ClipperControls>) {
//!         let drive = F::from_design(self.drive);
//!         part.run(|block, _side_chain| {
//!             let (input, mut output) = block.split();
//!             for channel in 0..output.channels().count() {
//!                 let Some(source) = input.get_plane(channel) else {
//!                     continue;
//!                 };
//!                 for (out, &sample) in output.plane_mut(channel).iter_mut().zip(source) {
//!                     let driven = sample * drive;
//!                     *out = driven / (F::from_design(1.0) + driven.abs());
//!                 }
//!             }
//!             Ok(())
//!         });
//!     }
//! }
//!
//! impl<F: Float> AudioEffectNode<F> for Clipper {
//!     type Effect = Clipping;
//!
//!     fn controls(&self) -> ClipperControls {
//!         self.controls.clone()
//!     }
//!     fn input_channels(&self) -> ChannelMap {
//!         ChannelMap::STEREO
//!     }
//!     fn output_channels(&self) -> ChannelMap {
//!         ChannelMap::STEREO
//!     }
//!     fn new_effect(
//!         &self,
//!         _: &RenderConfig,
//!         _channels: ChannelMap,
//!     ) -> Result<(Clipping, NoState), PrepareError> {
//!         Ok((Clipping { drive: 1.0 }, NoState))
//!     }
//! }
//!
//! let drive = Param::new(Db::new(12.0));
//! let mut node = Clipper {
//!     controls: ClipperControls { drive: drive.clone() },
//! };
//! # use tutti_graph_node::{Alignment, Arrival, OutputFrame, testing::NodeRig};
//! # use tutti_units::{Frame, Samples};
//! # let mut rig = NodeRig::<f32>::prepare(&mut node, RenderConfig::default())?;
//! # let [signal, _drive] = rig.declaration().audio_inputs().indices()?;
//! # let [out] = rig.declaration().audio_outputs().indices()?;
//! # rig.audio_input_mut(signal).plane_mut(0).fill(1.0);
//! # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
//! # rig.run(Samples::new(64), start)?;
//! # assert!((rig.audio_output(out).plane(0)[63] - 0.799).abs() < 0.001);
//!
//! // The checks every node passes. One of them counts allocations, so the test binary installs
//! // `Counting`. The shape is one signal input and one control input.
//! use tutti_graph_contract::{Change, Counting, Instance, LatencyBy, Shape, check_node};
//! #[global_allocator]
//! static ALLOCATOR: Counting = Counting;
//!
//! check_node(Shape::new(1, 1), LatencyBy::Onset, || {
//!     let controls = ClipperControls { drive: Param::new(Db::new(12.0)) };
//!     Instance::<f32>::new(Clipper { controls })
//! })
//! // A write of each control, for the check that it wakes a resting node.
//! .changes(0.0, || {
//!     let drive = Param::new(Db::new(12.0));
//!     let controls = ClipperControls { drive: drive.clone() };
//!     let turn = move || drive.store(Db::new(24.0));
//!     (Instance::<f32>::new(Clipper { controls }), vec![Change::new("drive", turn)])
//! })
//! .run()
//! .map_err(|failure| failure.to_string())?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! A node with a state answers the questions of [`StatefulProcessor`] in that state: how long it
//! sounds, whether it is at rest, how to move on over frames it did not run. Those answers are all
//! there is to resting and waking, and no check of a node tells you that they are true: test
//! `tail`, `is_at_rest` and `advance` with `check_stateful_processor` of `tutti-dsp-processor`.
//! Nor does a check know the range of a `per_frame` control's value with its modulation added: the
//! effect keeps that sum in range.
//!
//! # The ports of a node
//!
//! In this order: the signal, the side chain if there is one, one mono modulation input for each
//! control that has a law, in the order of the fields, and the output.
//!
//! # What the node does for you
//!
//! - **Reading.** The controls and their modulation are read on every 16th output frame.
//!   [`AudioEffect::set_controls`] is called when a value differs from the one it last had. A value
//!   the app writes is heard from the next of those frames, not from the start of the block.
//! - **Parts of a block.** [`AudioEffect::process`] is given the whole block while nothing moves.
//!   While a modulation input is driven, a control was written or the state is ramping, it is given
//!   at most 16 frames at a time. Size a buffer of your own by
//!   [`max_block`](tutti_graph_node::RenderConfig::max_block).
//! - **A node added while the graph plays** takes the controls as they are, at once; modulation
//!   moves them from the next point of the 16-frame grid on.
//! - **Rest.** A block is skipped while the signal, the side chain and every modulation input are
//!   silent, no control has a new value, and the state is at rest or its latency and tail have
//!   passed. The state is then moved on with [`advance`](StatefulProcessor::advance); it is never
//!   reset.

#![forbid(unsafe_code)]

mod controls;
mod effect;
mod runner;

pub use controls::{
    ChoiceValue, EffectControls, GroupModulations, ModulationList, ModulationSource, NumberValue,
    PortList, ValuesInOrder, require_choice_param, require_number_param,
};
pub use effect::{AudioEffect, AudioEffectNode, BlockPart, NoState};
pub use runner::prepare_effect;
pub use tutti_buffers;
pub use tutti_dsp_interpolation::{Modulation, Offset};
pub use tutti_dsp_processor::StatefulProcessor;
pub use tutti_graph_controls::{ControlLaw, DecibelLaw, Fits, LinearLaw, OctaveLaw};
pub use tutti_graph_node;
pub use tutti_nodes_effect_derive::{AudioEffectNode, EffectControls};
pub use tutti_units;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
