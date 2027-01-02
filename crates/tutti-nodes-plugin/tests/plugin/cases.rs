//! What the node does for the slot's plugin, read in the audio and in what the test plugin recorded.

use arc_lend::Publisher;
use libtest_mimic::Trial;
use tutti_events::Timed;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, RenderMode};
use tutti_midi1::system;
use tutti_nodes_contract::midi::{first_address, midi2_ump, note_off, note_on, timed};
use tutti_nodes_plugin::tutti_timeline::{At, Command, LoopRegion, Machine, StopMode, Transport};
use tutti_nodes_plugin::{PluginNodeControls, PluginNodeError};
use tutti_param::Param;
use tutti_plugin_db::Format;
use tutti_plugin_types::ParamId;
use tutti_shared_plugin::transcript::{Kind, Saved, field};
use tutti_ump::function_block::GroupsSpanned;
use tutti_ump::midi2::ChannelVoice;
use tutti_ump::{Address, Group, Message, Ump, sysex7};
use tutti_units::{Beat, Frame, Losses, Normalized, Samples};

use crate::app::{App, Case, Hosting, PluginNodeOf};
use crate::graph::{
    a_node_replaced_in_a_graph_keeps_notes_and_pedal,
    a_node_replaced_without_continuing_ends_notes_and_pedal,
    a_note_off_held_for_a_node_that_was_replaced_does_not_leave_the_note_on,
};
use crate::handover::{
    a_continuing_node_has_its_own_groups_and_bend_range,
    a_continuing_node_takes_over_without_allocating,
    a_control_ramp_sounds_the_same_however_the_blocks_are_cut,
    a_latency_changed_while_playing_reaches_the_next_node,
    a_node_is_out_of_date_once_its_slot_changes,
    a_node_made_before_its_plugin_is_made_again_when_it_starts,
    a_node_made_while_another_plays_costs_it_no_block,
    a_node_taken_over_from_leaves_the_new_one_its_notes,
    a_node_with_no_plugin_yet_allocates_nothing_in_its_first_block,
};
use crate::lifecycle::{
    a_key_struck_twice_is_down_until_both_notes_end, a_late_block_is_silent_and_counted,
    a_limit_without_end_waits_for_the_block, a_node_that_rests_sounds_as_one_run_in_every_block,
    a_note_kept_by_a_busy_gap_is_ended_with_the_node, a_note_off_in_a_late_block_gets_through,
    a_plugin_that_asks_for_a_block_wakes_its_node,
    a_plugin_that_fails_is_not_called_again_in_that_block,
    a_plugin_without_f64_plays_in_an_f64_graph, a_restore_wakes_a_node_at_rest,
    a_server_that_ends_has_its_notes_ended,
    a_transport_of_another_rate_is_refused_and_one_published_later_is_not_told,
    an_event_a_block_refuses_is_counted_once, an_offline_render_plays_every_block,
    events_held_and_then_dropped_are_counted, the_steady_time_never_goes_back,
};

/// The test plugin's scripts, as its `core::script` documents them.
pub(crate) mod word {
    pub(crate) const DELAY: u32 = 1;
    /// Every sample is the value of `Gain`, in dB.
    pub(crate) const LEVEL: u32 = 2;
    /// Every sample is the highest key that is down, or 0.
    pub(crate) const NOTES: u32 = 3;
    pub(crate) const HALVE: u32 = 5;
    /// Each note of the input comes out an octave up: notes of the plugin's own.
    pub(crate) const ECHO: u32 = 9;
    /// Never returns from a block.
    pub(crate) const HANG: u32 = 8;
    /// `Gain` is not automatable.
    pub(crate) const MANUAL_GAIN: u32 = 1 << 28;
    pub(crate) const REFUSE_PROCESS: u32 = 1 << 18;
    /// The plugin does not process `f64` samples.
    pub(crate) const NO_F64: u32 = 1 << 12;
    /// No tail, and the sound of [`NOTES`] fades out after the last key goes up.
    pub(crate) const RELEASE_TAIL: u32 = 3 << 4;
    /// Each block writes the test plugin's list of events.
    pub(crate) const EMIT: u32 = 6;
}

/// The test plugin's `Gain` parameter, by its id in CLAP and VST 3.
pub(crate) const GAIN: u32 = 0;

/// The id of `Gain` in `format`. An Audio Unit's ids are made from the key paths of its parameters.
fn gain_in(format: Format) -> ParamId {
    match format {
        Format::Au => ParamId::from_name("gain"),
        _ => ParamId::new(GAIN),
    }
}

/// How the test plugin is asked for notes of its own, and what it then gives.
pub(crate) struct OwnNotes {
    pub(crate) word: u32,
    /// The notes of the block that is given a C4 at frame 3.
    pub(crate) first: &'static [(usize, &'static str, u8)],
    /// The key of those that is still down after it.
    pub(crate) still_down: u8,
}

impl OwnNotes {
    /// The test plugin's Audio Unit has no `Echo`. There each block writes the list of `Emit`,
    /// whatever it is given: a C4 and a C#4, of which the C#4 ends in the block.
    pub(crate) fn in_format(format: Format) -> Self {
        match format {
            Format::Au => Self {
                word: word::EMIT,
                first: &[(0, "on", 60), (0, "on", 61), (2, "off", 61)],
                still_down: 60,
            },
            _ => Self {
                word: word::ECHO,
                first: &[(3, "on", 72)],
                still_down: 72,
            },
        }
    }
}

pub(crate) const BLOCK: usize = 64;
/// The frames of the tail the test plugin reports.
pub(crate) const TAIL: usize = 8191;
/// The frames of latency the test plugin reports when it delays.
const DELAY_LATENCY: usize = 137;
/// The parameter whose value, of 255, tells the plugin what to do.
pub(crate) const SCRIPT: u32 = 4;
/// CLAP: `process` answers `CLAP_PROCESS_SLEEP` from then on.
pub(crate) const STATUS_SLEEP: f64 = 84.0 / 255.0;
/// CLAP: `process` answers `CLAP_PROCESS_TAIL` from then on, as VST 3 does of itself.
pub(crate) const STATUS_TAIL: f64 = 83.0 / 255.0;
/// The frames the test plugin's release takes.
const RELEASE_FRAMES: usize = 1024;

type Run = fn(&App, Hosting);

/// The cases that run on an Audio Unit too: what the node does with sound, notes and a knob, which
/// says nothing of how a format words it.
const ON_AUDIO_UNITS: [&str; 15] = [
    "notes_reach_the_plugin_at_their_frames",
    "what_the_plugin_sounds_is_released",
    "a_removed_node_ends_the_notes_it_gave",
    "a_control_input_moves_its_parameter",
    "a_block_longer_than_the_slots_largest_is_split",
    "an_effect_passes_its_input_where_there_is_no_plugin",
    "an_instrument_is_silent_where_there_is_no_plugin",
    "a_node_that_continues_keeps_the_notes",
    "a_node_that_does_not_continue_ends_the_notes",
    "a_node_replaced_in_a_graph_keeps_notes_and_pedal",
    "a_node_replaced_without_continuing_ends_notes_and_pedal",
    "an_offline_render_plays_every_block",
    "a_server_that_ends_has_its_notes_ended",
    "a_node_is_out_of_date_once_its_slot_changes",
    "a_node_with_no_plugin_yet_allocates_nothing_in_its_first_block",
];

macro_rules! cases {
    ($($name:ident),* $(,)?) => {
        [$((stringify!($name), $name as Run)),*]
    };
}

pub(crate) fn trials(app: &App) -> Vec<Trial> {
    let every_hosting = cases![
        notes_reach_the_plugin_at_their_frames,
        what_the_plugin_sounds_is_released,
        a_removed_node_ends_the_notes_it_gave,
        a_control_input_moves_its_parameter,
        a_control_that_is_refused_is_an_error,
        a_block_longer_than_the_slots_largest_is_split,
        an_effect_passes_its_input_where_there_is_no_plugin,
        an_instrument_is_silent_where_there_is_no_plugin,
        another_configuration_is_refused,
        sysex_reaches_the_plugin_whole,
        a_cut_system_exclusive_message_is_lost_input,
        the_plugins_events_reach_the_graph,
        messages_without_an_event_are_counted,
        a_failed_block_is_silent_and_counted,
        the_notes_of_an_input_that_went_silent_are_ended,
        a_note_down_keeps_the_plugin_awake_until_both_ends_come,
        a_plugin_at_rest_is_woken,
        a_node_that_continues_keeps_the_notes,
        a_node_that_does_not_continue_ends_the_notes,
        the_plugin_is_told_that_the_host_records,
        a_block_takes_a_full_queue_of_changes,
        a_plugin_that_has_a_tail_rests_after_it,
        a_clap_plugin_rests_when_it_says_so,
        a_removed_plugin_leaves_its_node_silent,
        messages_of_other_groups_are_counted,
        the_plugin_is_told_the_transport,
        a_queued_change_is_told_on_its_frame,
        a_write_of_recording_wakes_a_plugin_at_rest,
        a_release_with_no_tail_is_heard_whole,
        a_tail_that_changes_is_taken_while_the_node_runs,
        a_node_replaced_in_a_graph_keeps_notes_and_pedal,
        a_node_replaced_without_continuing_ends_notes_and_pedal,
        a_node_made_while_another_plays_costs_it_no_block,
        a_continuing_node_has_its_own_groups_and_bend_range,
        a_node_taken_over_from_leaves_the_new_one_its_notes,
        a_continuing_node_takes_over_without_allocating,
        a_control_ramp_sounds_the_same_however_the_blocks_are_cut,
        a_node_made_before_its_plugin_is_made_again_when_it_starts,
        a_node_is_out_of_date_once_its_slot_changes,
        a_node_with_no_plugin_yet_allocates_nothing_in_its_first_block,
        a_latency_changed_while_playing_reaches_the_next_node,
        a_transport_of_another_rate_is_refused_and_one_published_later_is_not_told,
        a_late_block_is_silent_and_counted,
        a_limit_without_end_waits_for_the_block,
        an_event_a_block_refuses_is_counted_once,
        a_plugin_that_fails_is_not_called_again_in_that_block,
        a_note_off_in_a_late_block_gets_through,
        a_server_that_ends_has_its_notes_ended,
        a_plugin_without_f64_plays_in_an_f64_graph,
        a_note_off_held_for_a_node_that_was_replaced_does_not_leave_the_note_on,
        a_note_kept_by_a_busy_gap_is_ended_with_the_node,
        events_held_and_then_dropped_are_counted,
        an_offline_render_plays_every_block,
        the_steady_time_never_goes_back,
        a_restore_wakes_a_node_at_rest,
        a_plugin_that_asks_for_a_block_wakes_its_node,
        a_key_struck_twice_is_down_until_both_notes_end,
        a_node_that_rests_sounds_as_one_run_in_every_block,
    ];
    let mut trials = Vec::new();
    for hosting in Hosting::all() {
        trials.extend(
            every_hosting
                .iter()
                .map(|&(name, run)| trial(app, hosting, name, run)),
        );
    }
    for hosting in Hosting::audio_units() {
        let main_cases = every_hosting
            .iter()
            .filter(|(name, _)| ON_AUDIO_UNITS.contains(name));
        trials.extend(main_cases.map(|&(name, run)| trial(app, hosting, name, run)));
    }
    trials
}

pub(crate) fn trial(
    app: &App,
    hosting: Hosting,
    name: &str,
    run: impl FnOnce(&App, Hosting) + Send + 'static,
) -> Trial {
    let app = app.clone();
    Trial::test(format!("{hosting}::{name}"), move || {
        run(&app, hosting);
        Ok(())
    })
}

/// A node run block by block.
pub(crate) struct Player {
    pub(crate) rig: NodeRig<f32>,
    pub(crate) frame: u64,
    /// What every audio input has, on every frame.
    pub(crate) input: f32,
}

impl Player {
    pub(crate) fn new(node: &mut PluginNodeOf<f32>) -> Self {
        let mut rig = NodeRig::prepare(node, RenderConfig::default()).expect("the node prepares");
        rig.honour_idle(true);
        Self {
            rig,
            frame: 0,
            input: 0.0,
        }
    }

    pub(crate) fn output_frame(&self) -> OutputFrame {
        OutputFrame::new(
            Frame::new(self.frame),
            Alignment::new(Samples::ZERO),
            Arrival::new(Samples::ZERO),
        )
    }

    pub(crate) fn set_inputs(&mut self, events: &[Timed<Ump>]) {
        let ports: Vec<_> = self
            .rig
            .declaration()
            .audio_inputs()
            .iter()
            .map(|(port, _)| port)
            .collect();
        for port in ports {
            if self.input == 0.0 {
                self.rig.silence_audio_input(port);
            } else {
                let mut planes = self.rig.audio_input_mut(port);
                for channel in 0..planes.channels().count() {
                    planes.plane_mut(channel)[..BLOCK].fill(self.input);
                }
            }
        }
        if let Ok([port]) = self.rig.declaration().event_inputs().indices::<1>() {
            let slots = self.rig.event_input_mut(port);
            slots.clear();
            let mut block = slots.events_mut(Samples::new(BLOCK));
            for &event in events {
                block.push(event).expect("room for the event");
            }
        }
    }

    /// Runs a block with these events, and returns the first channel of the main output.
    pub(crate) fn play(&mut self, events: &[Timed<Ump>]) -> Vec<f32> {
        self.set_inputs(events);
        let output = self.output_frame();
        self.rig
            .run(Samples::new(BLOCK), output)
            .expect("the block runs");
        self.frame += BLOCK as u64;
        self.output()
    }

    /// Runs silent blocks until the node is skipped, `most` at most, and returns how many ran before.
    pub(crate) fn rest(&mut self, most: usize) -> Option<usize> {
        (0..most).find(|_| {
            self.play(&[]);
            self.rig.is_skipped()
        })
    }

    /// The node's final block.
    pub(crate) fn end(&mut self) {
        self.set_inputs(&[]);
        let output = self.output_frame();
        self.rig
            .end(Samples::new(BLOCK), output)
            .expect("the block runs");
    }

    pub(crate) fn output(&self) -> Vec<f32> {
        assert_eq!(self.rig.panic_message(), None);
        let outputs = self.rig.declaration().audio_outputs();
        let port = outputs.iter().next().expect("an output").0;
        self.rig.audio_output(port).plane(0)[..BLOCK].to_vec()
    }

    /// The notes of the last block at the first event output: the frame and the message.
    pub(crate) fn notes_out(&self) -> Vec<(usize, &'static str, u8)> {
        let ports = self.rig.declaration().event_outputs();
        let output = ports.iter().next().expect("an output").0;
        let events = self.rig.event_output(output).events(Samples::new(BLOCK));
        let read = |event: Timed<&Ump>| {
            let Ok(Message::Midi2ChannelVoice(_, voice)) = event.value.decode() else {
                return None;
            };
            let (what, note) = match voice {
                ChannelVoice::NoteOn { note, .. } => ("on", note),
                ChannelVoice::NoteOff { note, .. } => ("off", note),
                _ => return None,
            };
            Some((event.offset.get(), what, note.get()))
        };
        events.iter().filter_map(read).collect()
    }
}

pub(crate) fn note(message: ChannelVoice) -> Ump {
    midi2_ump(first_address(), message)
}

fn notes_reach_the_plugin_at_their_frames(app: &App, hosting: Hosting) {
    let mut made = app.make::<f32>(&Case::new(hosting, word::NOTES));
    let mut player = Player::new(&mut made.node);
    let heard = player.play(&[
        timed(10, note(note_on(60, 0x8000))),
        timed(40, note(note_off(60))),
    ]);
    assert_eq!(heard[..10], [0.0; 10]);
    assert_eq!(heard[10..40], [60.0; 30]);
    assert_eq!(heard[40..], [0.0; 24]);
}

fn what_the_plugin_sounds_is_released(app: &App, hosting: Hosting) {
    let own = OwnNotes::in_format(hosting.format);
    let mut made = app.make::<f32>(&Case::new(hosting, own.word));
    let mut player = Player::new(&mut made.node);
    player.play(&[timed(3, note(note_on(60, 0x8000)))]);
    assert_eq!(player.notes_out(), own.first);
    app.remove::<f32>(made.slot);
    player.play(&[]);
    assert_eq!(player.notes_out(), [(0, "off", own.still_down)]);
}

fn a_removed_node_ends_the_notes_it_gave(app: &App, hosting: Hosting) {
    let own = OwnNotes::in_format(hosting.format);
    let mut made = app.make::<f32>(&Case::new(hosting, own.word));
    let mut player = Player::new(&mut made.node);
    player.play(&[timed(0, note(note_on(60, 0x8000)))]);
    player.end();
    assert_eq!(
        player.notes_out().last(),
        Some(&(63, "off", own.still_down))
    );
    drop(player);
    let recorded = app.recorded::<f32>(made.slot);
    assert_eq!(recorded.of(Kind::NoteOff).count(), 1);
}

fn a_control_input_moves_its_parameter(app: &App, hosting: Hosting) {
    let mut case = Case::new(hosting, word::LEVEL);
    let gain = gain_in(hosting.format);
    case.inputs = vec![(gain.get(), 0.5)];
    let mut made = app.make::<f32>(&case);
    let knob = made.controls.params.param(gain).expect("a knob");
    let modulated = hosting.format == Format::Clap;
    let mut player = Player::new(&mut made.node);
    // -12 dB plus the value of 12 dB.
    assert_eq!(player.play(&[]), [-6.0; BLOCK]);
    let ports: Vec<_> = player.rig.declaration().audio_inputs().iter().collect();
    let control = ports[made.audio_inputs].0;
    // A quarter of the range from frame 32 of the block on.
    player.rig.audio_input_mut(control).plane_mut(0)[..32].fill(0.0);
    player.rig.audio_input_mut(control).plane_mut(0)[32..BLOCK].fill(0.25);
    let output = player.output_frame();
    player
        .rig
        .run(Samples::new(BLOCK), output)
        .expect("the block runs");
    player.frame += BLOCK as u64;
    let moved = player.output();
    assert_eq!(moved[..32], [-6.0; 32]);
    // The test plugin records a modulation and does not apply it.
    assert_eq!(moved[32..], [if modulated { -6.0 } else { -3.0 }; 32]);
    knob.store(Normalized::new(0.25).expect("a value"));
    assert_eq!(player.play(&[]), [-9.0; BLOCK]);
    drop(player);
    let recorded = app.recorded::<f32>(made.slot);
    let modulations: Vec<_> = recorded
        .of(Kind::Modulation)
        .map(|record| record.value)
        .collect();
    // A quarter of 12 dB, then none of it.
    let want: &[f64] = if modulated { &[3.0, 0.0] } else { &[] };
    assert_eq!(modulations, want);
}

fn a_control_that_is_refused_is_an_error(app: &App, hosting: Hosting) {
    let mut case = Case::new(hosting, word::LEVEL);
    let slot = app.load::<f32>(&case);
    let refused = |case: &Case| app.node::<f32>(slot, case.node_config()).err();
    case.inputs = vec![(GAIN, 0.5), (GAIN, 0.5)];
    assert_eq!(
        refused(&case),
        Some(PluginNodeError::AlreadyAnInput(ParamId::new(GAIN)))
    );
    case.inputs = vec![(999, 0.5)];
    assert_eq!(
        refused(&case),
        Some(PluginNodeError::NotAParameter(ParamId::new(999)))
    );
    // A VST 3 plugin cannot be modulated, so this one takes nothing of the signal.
    if hosting.format == tutti_plugin_db::Format::Vst3 {
        let mut case = Case::new(hosting, word::LEVEL | word::MANUAL_GAIN);
        let slot = app.load::<f32>(&case);
        case.inputs = vec![(GAIN, 0.5)];
        let error = app.node::<f32>(slot, case.node_config()).err();
        assert!(
            matches!(error, Some(PluginNodeError::Refused { .. })),
            "{error:?}"
        );
    }
}

fn a_block_longer_than_the_slots_largest_is_split(app: &App, hosting: Hosting) {
    let mut case = Case::new(hosting, word::NOTES);
    case.max_block = 16;
    let mut made = app.make::<f32>(&case);
    let mut player = Player::new(&mut made.node);
    let heard = player.play(&[
        timed(10, note(note_on(60, 0x8000))),
        timed(40, note(note_off(60))),
    ]);
    assert_eq!(heard[..10], [0.0; 10]);
    assert_eq!(heard[10..40], [60.0; 30]);
    assert_eq!(heard[40..], [0.0; 24]);
    assert_eq!(made.controls.losses.blocks.get().lost, 0);
}

fn an_effect_passes_its_input_where_there_is_no_plugin(app: &App, hosting: Hosting) {
    let mut made = app.make::<f32>(&Case::new(hosting, word::DELAY));
    let mut player = Player::new(&mut made.node);
    player.input = 0.5;
    for _ in 0..8 {
        player.play(&[]);
    }
    app.remove::<f32>(made.slot);
    for _ in 0..8 {
        player.play(&[]);
    }
    // Faded over by now: the dry input, as late as the plugin was.
    assert_eq!(player.play(&[]), [0.5; BLOCK]);
    player.input = 0.25;
    let mut heard = Vec::new();
    for _ in 0..4 {
        heard.extend(player.play(&[]));
    }
    assert_eq!(heard[..137], [0.5; 137]);
    assert_eq!(heard[137..], [0.25; 4 * BLOCK - 137]);
    assert_eq!(made.controls.losses.blocks.get().lost, 0);
}

fn an_instrument_is_silent_where_there_is_no_plugin(app: &App, hosting: Hosting) {
    let mut made = app.make::<f32>(&Case::new(hosting, word::NOTES));
    let mut player = Player::new(&mut made.node);
    player.play(&[timed(0, note(note_on(60, 0x8000)))]);
    app.remove::<f32>(made.slot);
    for _ in 0..8 {
        player.play(&[]);
    }
    let heard = player.play(&[timed(0, note(note_on(61, 0x8000)))]);
    assert_eq!(heard, [0.0; BLOCK]);
    assert_eq!(made.controls.losses.blocks.get().lost, 0);
    assert_eq!(made.controls.losses.input.get().lost, 1);
}

fn another_configuration_is_refused(app: &App, hosting: Hosting) {
    let mut made = app.make::<f32>(&Case::new(hosting, word::HALVE));
    let config = RenderConfig::default();
    let offline = RenderConfig::new(
        config.sample_rate(),
        config.max_block(),
        RenderMode::Offline,
    );
    NodeRig::<f32>::prepare(&mut made.node, offline).expect_err("a refusal");
}

fn sysex_reaches_the_plugin_whole(app: &App, hosting: Hosting) {
    let mut made = app.make::<f32>(&Case::new(hosting, word::HALVE));
    let mut player = Player::new(&mut made.node);
    let bytes: Vec<u8> = [0xF0].into_iter().chain(1..=20).chain([0xF7]).collect();
    let message = sysex7::Message::try_from(&bytes[..]).expect("a message");
    let packets: Vec<_> = message.packets(Group::MIN).collect();
    // Four packets, the last two in the next block.
    let at = |packets: &[Ump]| -> Vec<Timed<Ump>> {
        packets.iter().map(|&packet| timed(7, packet)).collect()
    };
    player.play(&at(&packets[..2]));
    player.play(&at(&packets[2..]));
    drop(player);
    let saved = app.recorded::<f32>(made.slot);
    let lengths: Vec<_> = saved.of(Kind::SysEx).map(|record| record.value).collect();
    assert_eq!(lengths, [22.0]);
    assert_eq!(made.controls.losses.input.get(), Losses::ZERO);
}

fn a_cut_system_exclusive_message_is_lost_input(app: &App, hosting: Hosting) {
    let mut made = app.make::<f32>(&Case::new(hosting, word::HALVE));
    let mut player = Player::new(&mut made.node);
    let bytes: Vec<u8> = [0xF0].into_iter().chain(1..=20).chain([0xF7]).collect();
    let message = sysex7::Message::try_from(&bytes[..]).expect("a message");
    let first = message.packets(Group::MIN).next().expect("a packet");
    // A note of its Group ends a message in progress.
    player.play(&[timed(0, first), timed(1, note(note_on(60, 0x8000)))]);
    drop(player);
    assert_eq!(made.controls.losses.input.get().total(), 1);
    assert_eq!(app.recorded::<f32>(made.slot).of(Kind::SysEx).count(), 0);
}

fn the_plugins_events_reach_the_graph(app: &App, hosting: Hosting) {
    let mut made = app.make::<f32>(&Case::new(hosting, word::EMIT));
    let mut player = Player::new(&mut made.node);
    player.play(&[]);
    // The first of the test plugin's `emit_events`, by its documentation.
    assert_eq!(
        player.notes_out(),
        [(0, "on", 60), (0, "on", 61), (2, "off", 61)]
    );
}

fn messages_without_an_event_are_counted(app: &App, hosting: Hosting) {
    let mut made = app.make::<f32>(&Case::new(hosting, word::HALVE));
    let mut player = Player::new(&mut made.node);
    let clock = Message::System(
        Group::MIN,
        system::Message::RealTime(system::RealTime::TimingClock),
    )
    .into();
    player.play(&[timed(0, clock)]);
    assert_eq!(made.controls.losses.unsupported.get().total(), 1);
}

fn a_failed_block_is_silent_and_counted(app: &App, hosting: Hosting) {
    let mut made = app.make::<f32>(&Case::new(hosting, word::HALVE | word::REFUSE_PROCESS));
    let mut player = Player::new(&mut made.node);
    player.input = 0.5;
    for blocks in 1..=3 {
        assert_eq!(player.play(&[]), [0.0; BLOCK]);
        assert_eq!(made.controls.losses.blocks.get().total(), blocks);
    }
}

fn the_notes_of_an_input_that_went_silent_are_ended(app: &App, hosting: Hosting) {
    let mut made = app.make::<f32>(&Case::new(hosting, word::NOTES));
    let mut player = Player::new(&mut made.node);
    let sensing: Ump = Message::System(
        Group::MIN,
        system::Message::RealTime(system::RealTime::ActiveSensing),
    )
    .into();
    // 330 ms at 48 kHz: 247 blocks and a half.
    const SILENCE: usize = 15_840;

    // Without Active Sensing a silent input says nothing: the note stays.
    player.play(&[timed(0, note(note_on(60, 0x8000)))]);
    for _ in 0..2 * SILENCE / BLOCK {
        assert_eq!(player.play(&[]), [60.0; BLOCK]);
    }
    // With it, every message puts the end off again.
    player.play(&[timed(0, sensing)]);
    for _ in 0..SILENCE / BLOCK - 1 {
        assert_eq!(player.play(&[]), [60.0; BLOCK]);
    }
    player.play(&[timed(0, sensing)]);
    for _ in 0..SILENCE / BLOCK - 1 {
        assert_eq!(player.play(&[]), [60.0; BLOCK]);
    }
    // 330 ms after the last message is half way into this block.
    let ended = player.play(&[]);
    assert_eq!(ended[..BLOCK / 2], [60.0; BLOCK / 2]);
    assert_eq!(ended[BLOCK / 2 + 1..], [0.0; BLOCK / 2 - 1]);
}

fn a_note_down_keeps_the_plugin_awake_until_both_ends_come(app: &App, hosting: Hosting) {
    // A CLAP plugin says itself when it is done, and the test plugin never does.
    if hosting.format == Format::Clap {
        return;
    }
    let mut made = app.make::<f32>(&Case::new(hosting, word::HALVE));
    let mut player = Player::new(&mut made.node);
    let on = note(note_on(60, 0x8000));
    player.play(&[timed(0, on), timed(0, on), timed(1, note(note_off(60)))]);
    assert_eq!(player.rest(2 * TAIL / BLOCK), None);
    player.play(&[timed(0, note(note_off(60)))]);
    assert!(player.rest(2 * TAIL / BLOCK).is_some());
}

fn a_plugin_at_rest_is_woken(app: &App, hosting: Hosting) {
    if hosting.format == Format::Clap {
        return;
    }
    let case = Case::new(hosting, word::HALVE);
    let mut made = app.make::<f32>(&case);
    let knob = made
        .controls
        .params
        .param(ParamId::new(GAIN))
        .expect("a knob");
    let mut player = Player::new(&mut made.node);
    player.rest(2 * TAIL / BLOCK).expect("it rests");
    player.play(&[]);
    assert!(player.rig.is_skipped(), "it rests before");
    knob.store(Normalized::new(0.75).expect("a value"));
    player.play(&[]);
    assert!(!player.rig.is_skipped(), "a knob calls it");
    player.rest(2 * TAIL / BLOCK).expect("it rests again");
    player.play(&[timed(0, note(note_on(60, 0x8000)))]);
    assert!(!player.rig.is_skipped(), "an event calls it");
}

fn a_node_that_continues_keeps_the_notes(app: &App, hosting: Hosting) {
    let case = Case::new(hosting, word::NOTES);
    let mut first = app.make::<f32>(&case);
    let mut player = Player::new(&mut first.node);
    assert_eq!(
        player.play(&[timed(0, note(note_on(60, 0x8000)))]),
        [60.0; BLOCK]
    );
    let config = case.node_config().continuing(&first.controls);
    let mut next = app.node::<f32>(first.slot, config).expect("a node");
    // A graph that is given the next node under the first one's key takes them for one node, and
    // gives the first no final block.
    let declared = player.rig.declaration().continuity();
    assert!(declared.is_some());
    let mut player = Player::new(&mut next.node);
    assert_eq!(player.rig.declaration().continuity(), declared);
    assert_eq!(player.play(&[]), [60.0; BLOCK]);
}

fn a_node_that_does_not_continue_ends_the_notes(app: &App, hosting: Hosting) {
    let case = Case::new(hosting, word::NOTES);
    let mut first = app.make::<f32>(&case);
    let mut player = Player::new(&mut first.node);
    assert_eq!(
        player.play(&[timed(0, note(note_on(60, 0x8000)))]),
        [60.0; BLOCK]
    );
    let mut next = app
        .node::<f32>(first.slot, case.node_config())
        .expect("a node");
    let declared = player.rig.declaration().continuity();
    let mut player = Player::new(&mut next.node);
    assert_ne!(player.rig.declaration().continuity(), declared);
    assert_eq!(player.play(&[]), [0.0; BLOCK]);
}

fn the_plugin_is_told_that_the_host_records(app: &App, hosting: Hosting) {
    let recording = Param::new(false);
    let mut case = Case::new(hosting, word::HALVE);
    case.recording = Some(recording.clone());
    let mut made = app.make::<f32>(&case);
    let mut player = Player::new(&mut made.node);
    // Sound, so that the plugin is called in each block.
    player.input = 0.5;
    for on in [false, true, false] {
        recording.store(on);
        player.play(&[]);
    }
    drop(player);
    let told = told_states(hosting, &app.recorded::<f32>(made.slot));
    assert_eq!(told, [(false, false), (false, true), (false, false)]);
}

fn a_block_takes_a_full_queue_of_changes(app: &App, hosting: Hosting) {
    let mut case = Case::new(hosting, word::HALVE);
    let mut machine = Machine::new(crate::app::song());
    for k in 1..=Machine::CAPACITY as u64 {
        let seek = Command::Seek {
            to: Beat::new(k as f64),
            at: At::Frame(Frame::new(k)),
        };
        machine.command(seek, Frame::ZERO).expect("a command");
    }
    case.transport = Publisher::new(machine.transport().clone());
    let mut made = app.make::<f32>(&case);
    Player::new(&mut made.node).play(&[]);
    let saved = app.recorded::<f32>(made.slot);
    let starts: Vec<_> = saved.of(Kind::Block).map(|record| record.value).collect();
    let want: Vec<_> = (0..=Machine::CAPACITY).map(|frame| frame as f64).collect();
    assert_eq!(starts, want);
    assert_eq!(made.controls.losses.blocks.get(), Losses::ZERO);
}

fn a_plugin_that_has_a_tail_rests_after_it(app: &App, hosting: Hosting) {
    if hosting.format == Format::Clap {
        return;
    }
    for (word, frames) in [(word::HALVE, TAIL), (word::DELAY, DELAY_LATENCY + TAIL)] {
        let mut made = app.make::<f32>(&Case::new(hosting, word));
        let mut player = Player::new(&mut made.node);
        assert_eq!(player.rest(2 * TAIL / BLOCK), Some(frames.div_ceil(BLOCK)));
    }
}

fn a_clap_plugin_rests_when_it_says_so(app: &App, hosting: Hosting) {
    if hosting.format != tutti_plugin_db::Format::Clap {
        return;
    }
    let mut made = app.make::<f32>(&Case::new(hosting, word::HALVE));
    let script = made
        .controls
        .params
        .param(ParamId::new(SCRIPT))
        .expect("a knob");
    let mut player = Player::new(&mut made.node);
    assert_eq!(player.rest(4), None);
    script.store(Normalized::new(STATUS_SLEEP).expect("a value"));
    // The block that has the value answers it.
    assert_eq!(player.rest(4), Some(1));
}

fn a_removed_plugin_leaves_its_node_silent(app: &App, hosting: Hosting) {
    let mut made = app.make::<f32>(&Case::new(hosting, word::NOTES));
    let mut player = Player::new(&mut made.node);
    assert_eq!(
        player.play(&[timed(0, note(note_on(60, 0x8000)))]),
        [60.0; BLOCK]
    );
    app.remove::<f32>(made.slot);
    // The sound fades out over the first blocks of the gap.
    for _ in 0..4 {
        player.play(&[]);
    }
    assert_eq!(player.play(&[]), [0.0; BLOCK]);
    assert_eq!(made.controls.losses.blocks.get(), Losses::ZERO);
}

fn messages_of_other_groups_are_counted(app: &App, hosting: Hosting) {
    let sysex = sysex7::Message::try_from(&[0xF0, 0x7D, 0xF7][..]).expect("a message");
    let group = Group::new(1).expect("a group");
    let in_group = Address {
        group,
        ..first_address()
    };
    let mut events = vec![timed(0, midi2_ump(in_group, note_on(60, 0x8000)))];
    events.extend(sysex.packets(group).map(|packet| timed(0, packet)));
    for (groups, key, lost, messages) in [(1, 0.0, 2, 0), (2, 60.0, 0, 1)] {
        let mut case = Case::new(hosting, word::NOTES);
        case.groups = GroupsSpanned::new(groups).expect("a count of groups");
        let mut made = app.make::<f32>(&case);
        let mut player = Player::new(&mut made.node);
        assert_eq!(player.play(&events), [key; BLOCK]);
        drop(player);
        assert_eq!(made.controls.losses.unsupported.get().total(), lost);
        assert_eq!(
            app.recorded::<f32>(made.slot).of(Kind::SysEx).count(),
            messages
        );
    }
}

fn the_plugin_is_told_the_transport(app: &App, hosting: Hosting) {
    // 120 BPM at 48 kHz: 24 000 frames a beat, in a loop from beat 0.25 to beat 1.5.
    let mut case = Case::new(hosting, word::HALVE);
    case.transport = Publisher::new(looped());
    let mut made = app.make::<f32>(&case);
    let mut player = Player::new(&mut made.node);
    // The song begins at beat 0.25, so its first pass ends at frame 30 000. 6000 frames later it is
    // at beat 0.5.
    player.frame = 36_000;
    player.play(&[]);
    drop(player);
    let saved = app.recorded::<f32>(made.slot);
    // CLAP counts beats and seconds in units of 2^-31.
    let fixed = f64::from(1_u32 << 31);
    let want = match hosting.format {
        tutti_plugin_db::Format::Clap => [
            (field::TEMPO, 120.0),
            (field::BEATS, 0.5 * fixed),
            (field::LOOP_START_BEATS, 0.25 * fixed),
            (field::LOOP_END_BEATS, 1.5 * fixed),
            (field::SECONDS, 0.25 * fixed),
        ],
        _ => [
            (field::TEMPO, 120.0),
            (field::BEATS, 0.5),
            (field::LOOP_START_BEATS, 0.25),
            (field::LOOP_END_BEATS, 1.5),
            (field::PROJECT_SAMPLES, 12_000.0),
        ],
    };
    let at = saved
        .records
        .iter()
        .rposition(|record| record.kind == Kind::Transport)
        .expect("a transport");
    for (id, value) in want {
        let got = saved.records[at + 1..]
            .iter()
            .take_while(|record| record.kind == Kind::TransportValue)
            .find(|record| record.id == id)
            .map(|record| record.value);
        assert_eq!(got, Some(value), "field {id}");
    }
}

fn a_queued_change_is_told_on_its_frame(app: &App, hosting: Hosting) {
    let mut machine = Machine::new(crate::app::song());
    let at = |frame| At::Frame(Frame::new(frame));
    let commands = [
        Command::Seek {
            to: Beat::new(4.0),
            at: at(20),
        },
        Command::Play { at: at(20) },
        Command::Stop {
            mode: StopMode::Stop,
            at: at(50),
        },
    ];
    for command in commands {
        machine.command(command, Frame::ZERO).expect("a command");
    }
    let mut case = Case::new(hosting, word::NOTES);
    case.transport = Publisher::new(machine.transport().clone());
    let mut made = app.make::<f32>(&case);
    let mut player = Player::new(&mut made.node);
    // Around the first change and on each.
    let on = |frame| timed(frame, note(note_on(60, 0x8000)));
    let off = |frame| timed(frame, note(note_off(60)));
    let heard = player.play(&[on(19), off(20), on(30), off(40), on(50)]);
    let down = |frame| matches!(frame, 19 | 30..40 | 50..);
    let want: Vec<_> = (0..BLOCK)
        .map(|frame| if down(frame) { 60.0 } else { 0.0 })
        .collect();
    assert_eq!(heard, want);
    drop(player);
    let saved = app.recorded::<f32>(made.slot);
    // The calls start on the frames of the changes, and what is told of the song changes there.
    let starts: Vec<_> = saved.of(Kind::Block).map(|record| record.value).collect();
    assert_eq!(starts, [0.0, 20.0, 50.0]);
    let playing: Vec<_> = told_states(hosting, &saved)
        .iter()
        .map(|&(playing, _)| playing)
        .collect();
    assert_eq!(playing, [false, true, false]);
    assert_eq!(made.controls.losses.blocks.get(), Losses::ZERO);
}

fn a_write_of_recording_wakes_a_plugin_at_rest(app: &App, hosting: Hosting) {
    if hosting.format == Format::Clap {
        return;
    }
    let recording = Param::new(false);
    let mut case = Case::new(hosting, word::HALVE);
    case.recording = Some(recording.clone());
    let mut made = app.make::<f32>(&case);
    let mut player = Player::new(&mut made.node);
    player.rest(2 * TAIL / BLOCK).expect("it rests");
    for on in [true, false] {
        player.play(&[]);
        assert!(player.rig.is_skipped(), "it rests before {on}");
        recording.store(on);
        player.play(&[]);
        assert!(!player.rig.is_skipped(), "it is called for {on}");
        player.rest(2 * TAIL / BLOCK).expect("it rests again");
    }
}

/// 120 BPM, playing a loop from beat 0.25 to beat 1.5.
fn looped() -> Transport {
    let mut machine = Machine::new(crate::app::song());
    let commands = [
        Command::Loop {
            region: Some(LoopRegion::new(Beat::new(0.25), Beat::new(1.5)).expect("a loop")),
            at: At::Frame(Frame::ZERO),
        },
        Command::Seek {
            to: Beat::new(0.25),
            at: At::Frame(Frame::ZERO),
        },
        Command::Play {
            at: At::Frame(Frame::ZERO),
        },
    ];
    for command in commands {
        machine.command(command, Frame::ZERO).expect("a command");
    }
    machine.transport().clone()
}

/// Has a CLAP plugin answer its blocks with its tail, as a VST 3 one always does.
fn answer_with_the_tail(controls: &PluginNodeControls, hosting: Hosting) {
    if hosting.format == Format::Clap {
        let script = controls.params.param(ParamId::new(SCRIPT)).expect("a knob");
        script.store(Normalized::new(STATUS_TAIL).expect("a value"));
    }
}

fn a_release_with_no_tail_is_heard_whole(app: &App, hosting: Hosting) {
    let word = word::NOTES | word::RELEASE_TAIL;
    let mut made = app.make::<f32>(&Case::new(hosting, word));
    answer_with_the_tail(&made.controls, hosting);
    let mut player = Player::new(&mut made.node);
    assert_eq!(
        player.play(&[timed(0, note(note_on(60, 0x8000)))]),
        [60.0; BLOCK]
    );
    let mut heard = player.play(&[timed(0, note(note_off(60)))]);
    while heard.len() < RELEASE_FRAMES {
        heard.extend(player.play(&[]));
        assert!(!player.rig.is_skipped(), "cut at frame {}", heard.len());
    }
    let left = |frame: usize| 60.0 * (RELEASE_FRAMES - frame) as f32 / RELEASE_FRAMES as f32;
    assert_eq!(heard, (0..RELEASE_FRAMES).map(left).collect::<Vec<_>>());
    player.rest(2).expect("it rests once the release is over");
}

fn a_tail_that_changes_is_taken_while_the_node_runs(app: &App, hosting: Hosting) {
    let mut made = app.make::<f32>(&Case::new(hosting, word::HALVE));
    answer_with_the_tail(&made.controls, hosting);
    let mut player = Player::new(&mut made.node);
    let long = Some(TAIL.div_ceil(BLOCK));
    assert_eq!(player.rest(2 * TAIL / BLOCK), long);
    // The same instance, activated again with no tail: the node stays.
    app.restore::<f32>(hosting.format, made.slot, word::HALVE | word::RELEASE_TAIL);
    answer_with_the_tail(&made.controls, hosting);
    // The plugin is heard again after the gap of the activation, faded in.
    player.input = 0.5;
    for _ in 0..4 {
        player.play(&[]);
    }
    assert_eq!(player.play(&[]), [0.25; BLOCK]);
    player.input = 0.0;
    let blocks = player.rest(2 * TAIL / BLOCK).expect("it rests");
    assert!(blocks <= 1, "{blocks} blocks");
}

/// Whether the song played and whether the host recorded, as each block of the plugin was told.
fn told_states(hosting: Hosting, saved: &Saved) -> Vec<(bool, bool)> {
    // CLAP: `CLAP_TRANSPORT_IS_PLAYING` and `_RECORDING`; VST 3: `kPlaying` and `kRecording`.
    let (playing, recording) = match hosting.format {
        tutti_plugin_db::Format::Clap => (1 << 4, 1 << 5),
        _ => (1 << 1, 1 << 3),
    };
    saved
        .of(Kind::Transport)
        .map(|record| (record.id & playing != 0, record.id & recording != 0))
        .collect()
}
