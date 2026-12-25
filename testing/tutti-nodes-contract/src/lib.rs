//! The checks every tutti node passes.
//!
//! A check takes `make`, a closure that builds a fresh [`Instance`] of the node each time it is
//! called, the [`Shape`] of the node's audio ports and a `RenderConfig`; it panics with a message
//! that names the failed rule. The checks run through [`NodeRig`](tutti_graph_node::testing::NodeRig):
//! an input of exact zeros is marked silent with `silence_audio_input` where a check presents it as
//! the renderer does an unwired one, and a node is skipped while idle with `honour_idle`.
//!
//! A node under test has audio inputs, audio outputs, event inputs, event outputs and in-place ports.
//! Its audio inputs are the signal inputs, of any width, followed by `controls` mono control
//! inputs, and `signals` counts the signal inputs and the in-place audio ports. An in-place audio
//! port is a signal input that comes after the others and an audio output that comes after the
//! others; an in-place event port is an event input and an event output the same way. The events of its event inputs are part of the [`Instance`]
//! ([`with_events`](Instance::with_events)), at frames of the script, and every check gives them to
//! the node as the renderer does: each call gets the events that fall inside it, and a call with an
//! event is never skipped. A check whose verdict rests on the events refuses a case that gives an
//! event input none.
//!
//! A check that compares outputs compares the events of the event outputs with them, exactly: the
//! same packets, word for word, at the same frames, port by port in the order the node gave them.
//! The `bound` a check takes is for samples; no event may differ. The checks that compare a
//! node's events, and [`process_does_not_allocate`], refuse a case in which an event output gives
//! none. The checks of written samples, of non-finite input and of the latency of an impulse read audio
//! alone; the latency of an event has checks of its own.
//!
//! | Check | Rule |
//! |---|---|
//! | [`writes_every_output_sample`] | every sample of every output is written, on every call |
//! | [`non_finite_input_does_not_latch`] | a NaN or an infinity is passed on and nothing is kept |
//! | [`impulse_arrives_at_latency`] | the first response is at the declared latency |
//! | [`impulse_is_centred_on_latency`] | the response of a linear-phase node is centred on the declared latency |
//! | [`impulse_on_output_is_centred_on_latency`] | the same, on one audio output of a node that splits its input |
//! | [`fundamental_group_delay_is_latency`] | the group delay of the fundamental of an oversampled rate-independent medium is the declared latency |
//! | [`event_arrives_at_latency`] | the first event an event gives is at the declared latency |
//! | [`events_are_centred_on_latency`] | the events an event gives are centred on the declared latency |
//! | [`idle_is_honest`] | honouring or dropping the idle reports gives the same bits, and a report comes after the ring-out |
//! | [`write_while_skipped_is_heard`] | a cell written while the node is skipped is heard from the first call after it |
//! | [`every_cell_wakes`] | a write to any one cell wakes a skipped node, which plays as one called all along |
//! | [`event_while_skipped_is_heard`] | an event wakes a skipped node, acts from its frame on, and the node plays as one called all along |
//! | [`silent_control_equals_cell`] | a silent control input moves nothing |
//! | [`output_does_not_depend_on_the_cut`] | the same stream gives the same bits in blocks of any length |
//! | [`first_call_equals_silence_before`] | a node first called mid-stream plays as one called from frame 0 through silence |
//! | [`f32_agrees_with_f64`] | the two widths play the same stream to within a stated bound |
//! | [`f32_agrees_with_f64_over`] | the same over the first frames, for widths that part for good after them |
//! | [`process_does_not_allocate`] | `process` allocates and frees nothing |
//! | [`events_stay_within_the_declared_rate`] | no event output goes past its declared rate, and no event is refused |
//!
//! A sink (a meter, a tap) has no output for those checks to compare. It is checked by its
//! readings, which the case reads through a [`Sink`]:
//!
//! | Check | Rule |
//! |---|---|
//! | [`readings_do_not_depend_on_the_cut`] | the same stream gives the same readings at the same frames in blocks of any length |
//! | [`idle_reports_keep_the_readings`] | honouring or dropping the idle reports gives the same readings |
//! | [`f32_readings_agree_with_f64`] | the two widths publish the same readings to within a stated bound |
//! | [`non_finite_input_leaves_readings_finite`] | a NaN or an infinity in the input leaves no reading that is NaN or `+inf` |
//!
//! [`process_does_not_allocate`] applies to a sink as it stands.
//!
//! The table of every node of the repository, with the latency each states, is the `table` test of
//! this crate (N111); [`declaration_of`] reads what a node declares for it.
//!
//! The figures the test binaries of the node crates share are here too ([`script()`], [`played`], [`assert_near`],
//! [`amplitude`], [`tone`], [`through_runner`] and the rest of the measuring helpers).
//!
//! What a test of a node that follows a transport is given (constructed songs and the place each has at
//! every frame) is [`song`].
//!
//! What a test of a node driven by MIDI adds (the packets it is given, its outputs as streams) is
//! [`midi`].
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
