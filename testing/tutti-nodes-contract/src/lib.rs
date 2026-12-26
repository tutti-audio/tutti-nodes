//! Checks that every node passes: a test calls them on its node.
//!
//! A *node* makes or changes sound in an audio graph. The graph relies on rules that the compiler
//! cannot check, such as writing every output sample. Each function here checks one rule.
//!
//! # Examples
//!
//! A check takes a closure that builds a fresh [`Instance`] of the node, the [`Shape`] of its audio
//! ports and a `RenderConfig`. It panics with a message that names the rule that failed:
//!
//! ```
//! use tutti_buffers::ChannelMap;
//! use tutti_graph_node::RenderConfig;
//! use tutti_nodes_contract::{Instance, Shape, writes_every_output_sample};
//! use tutti_nodes_gain::Gain;
//! use tutti_units::Db;
//!
//! // One input that carries sound, then one mono control input.
//! let shape = Shape { signals: 1, controls: 1 };
//! let make = || Instance::new(Gain::<f32>::new(ChannelMap::MONO, Db::new(-6.0)).0);
//! writes_every_output_sample(make, shape, RenderConfig::default());
//! ```
//!
//! # How a node is driven
//!
//! The checks run a node alone with [`NodeRig`](tutti_graph_node::testing::NodeRig). Where a check
//! presents an input as the graph presents one with no wire, it gives exact zeros and marks them
//! silent. A node that reports idle is skipped where the check says so.
//!
//! The inputs that carry sound come first, of any width, followed by `controls` mono control
//! inputs. `signals` counts the sound inputs and the in-place audio ports. An *in-place* port is
//! one buffer used as input and output: it counts after the other inputs and after the other
//! outputs. An in-place event port is an event input and an event output in the same way.
//!
//! The events of a node's event inputs are part of its [`Instance`]
//! ([`with_events`](Instance::with_events)), at frames of the script. Each call gets the events
//! that fall inside it, and a call with an event is never skipped. A check that depends on events
//! refuses a case that gives an event input none.
//!
//! Checks that compare outputs also compare event outputs, exactly: the same packets, word for
//! word, on the same frames, in the order each port gave them. A `bound` applies to samples only.
//! Those checks, and [`process_does_not_allocate`], refuse a case in which an event output gives
//! nothing. The checks of written samples, of non-finite input and of an impulse's latency read
//! audio alone. The latency of an event has checks of its own.
//!
//! # The checks
//!
//! | Check | Rule |
//! |---|---|
//! | [`writes_every_output_sample`] | every sample of every output is written, on every call |
//! | [`non_finite_input_does_not_latch`] | a NaN or an infinity is passed on and nothing is kept |
//! | [`impulse_arrives_at_latency`] | the first response is at the declared latency |
//! | [`impulse_is_centred_on_latency`] | a linear-phase response is centred on the declared latency |
//! | [`impulse_on_output_is_centred_on_latency`] | the same, on one output of a node that splits its input |
//! | [`fundamental_group_delay_is_latency`] | the fundamental of an oversampled node is delayed by the declared latency |
//! | [`event_arrives_at_latency`] | the first event an event gives is at the declared latency |
//! | [`events_are_centred_on_latency`] | the events an event gives are centred on the declared latency |
//! | [`idle_is_honest`] | skipping or not gives the same bits, and idle is reported after the tail |
//! | [`write_while_skipped_is_heard`] | a knob turned while the node is skipped is heard at once |
//! | [`every_cell_wakes`] | each knob wakes a skipped node, which plays as one called all along |
//! | [`event_while_skipped_is_heard`] | an event wakes a skipped node and acts from its frame |
//! | [`silent_control_equals_cell`] | a silent control input moves nothing |
//! | [`output_does_not_depend_on_the_cut`] | blocks of any length give the same bits |
//! | [`first_call_equals_silence_before`] | a node first called mid-stream plays as one that heard silence before |
//! | [`f32_agrees_with_f64`] | the two sample types agree within a stated bound |
//! | [`f32_agrees_with_f64_over`] | the same over the first frames, for widths that part for good after |
//! | [`process_does_not_allocate`] | `process` allocates and frees nothing |
//! | [`events_stay_within_the_declared_rate`] | no event output exceeds its rate, and none is refused |
//!
//! A *sink*, such as a meter or a tap, has no output to compare. Its case reads it through a
//! [`Sink`]:
//!
//! | Check | Rule |
//! |---|---|
//! | [`readings_do_not_depend_on_the_cut`] | blocks of any length give the same readings on the same frames |
//! | [`idle_reports_keep_the_readings`] | skipping or not gives the same readings |
//! | [`f32_readings_agree_with_f64`] | the two sample types agree within a stated bound |
//! | [`non_finite_input_leaves_readings_finite`] | a NaN or an infinity in leaves no reading NaN or `+inf` |
//!
//! [`process_does_not_allocate`] applies to a sink as it is.
//!
//! # Other helpers
//!
//! - [`declaration_of`] reads the ports and latency a node declares.
//! - [`script()`], [`played`], [`assert_near`], [`amplitude`], [`tone`] and [`through_runner`] are
//!   what the node crates' tests measure with.
//! - [`song`] makes songs for a node that follows a transport.
//! - [`midi`] makes the MIDI packets for a node driven by MIDI.
// The `table` test of this crate lists every node of the repository with the latency each states
// (N111).
#![forbid(unsafe_code)]

mod check;
mod measure;
pub mod midi;
mod release;
mod script;
mod sink;
pub mod song;
mod synced;

pub use check::{
    CellWrite, IdleSummary, Rendered, SkipWrite, declaration_of, event_arrives_at_latency,
    event_while_skipped_is_heard, events_are_centred_on_latency,
    events_stay_within_the_declared_rate, every_cell_wakes, f32_agrees_with_f64,
    f32_agrees_with_f64_over, first_call_equals_silence_before, fundamental_group_delay_is_latency,
    idle_is_honest, impulse_arrives_at_latency, impulse_is_centred_on_latency,
    impulse_on_output_is_centred_on_latency, non_finite_input_does_not_latch,
    output_does_not_depend_on_the_cut, process_does_not_allocate, render, render_honouring_idle,
    silent_control_equals_cell, write_while_skipped_gives, write_while_skipped_is_heard,
    writes_every_output_sample,
};
pub use measure::{
    amplitude, assert_near, assert_same_after, assert_same_bits, bits, channel, frames_to_rest,
    played, played_unwired, played_with_config, script, through_runner, tone,
};
pub use release::{
    RELEASE_BLOCK, Released, naks_the_time_it_sent, releases_what_it_sounds, stops_what_it_started,
};
pub use script::{
    Instance, MAX_CONTROLS, MAX_SIGNALS, Shape, Source, Step, sound_between_silences,
    standard_script,
};
pub use sink::{
    Combine, Sink, SinkReading, f32_readings_agree_with_f64, idle_reports_keep_the_readings,
    non_finite_input_leaves_readings_finite, readings_do_not_depend_on_the_cut,
};
pub use synced::{
    SYNCED_BLOCK, heard_publishing, queued_changes_are_sent_on_their_frames,
    queued_changes_sound_on_their_frames, refuses_the_other_rate, rendered_publishing, song_at,
};
