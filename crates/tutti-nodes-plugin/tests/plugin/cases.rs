//! What the node does for its plugin, read in the audio and in what the test plugin recorded.

use arc_lend::Publisher;
use std::path::PathBuf;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use libtest_mimic::Trial;
use tutti_buffers::{ChannelMap, Float};
use tutti_events::Timed;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    Alignment, Arrival, Node, OutputFrame, PrepareError, RenderConfig, RenderMode,
};
#[cfg(target_os = "linux")]
use tutti_graph_node::{Declaration, PrepareContext, Processor};
use tutti_midi1::data_format::system_exclusive;
use tutti_midi1::system;
use tutti_nodes_contract::midi::{
    control_change, first_address, midi2_ump, note_off, note_on, timed,
};
use tutti_nodes_contract::releases_what_it_sounds;
use tutti_nodes_contract::song::Song;
#[cfg(feature = "serde")]
use tutti_nodes_plugin::SavedPlugin;
use tutti_nodes_plugin::tutti_plugin::param::ParamId;
use tutti_nodes_plugin::tutti_plugin::{
    Direction, ErrorKind, Format, Notice, PortConfigId, PortRole, ProcessMode, State,
};
use tutti_nodes_plugin::tutti_timeline::tutti_tempo::TempoMap;
use tutti_nodes_plugin::tutti_timeline::{At, Command, Machine, Playback, StopMode, Transport};
use tutti_nodes_plugin::{HostedConfig, NodeError, PluginEvent, PluginSettings};
use tutti_param::{Controls, Param};
#[cfg(target_os = "linux")]
use tutti_rt_seqlock::Generation;
use tutti_shared_plugin::transcript::{Kind, Saved, field};
use tutti_ump::function_block::GroupsSpanned;
use tutti_ump::midi2::{ChannelVoice, Velocity};
use tutti_ump::sysex7;
use tutti_ump::{Group, Message, Ump};
use tutti_units::{Beat, Bpm, Frame, Losses, SampleRate, Samples};

#[cfg(target_os = "linux")]
use crate::app::send_signal;
use crate::app::{self, App, Case, Hosting, LIMIT, Made, PluginNodeOf, Runs, normalized};
use crate::au;
use crate::model;

/// The test plugin's scripts, as its `core::script` documents them.
pub(crate) mod word {
    pub(crate) const DELAY: u32 = 1;
    /// Every sample is the value of `Gain`, in dB.
    pub(crate) const LEVEL: u32 = 2;
    /// Every sample is the highest key that is down, or 0.
    pub(crate) const NOTES: u32 = 3;
    pub(crate) const HALVE: u32 = 5;
    /// Each block writes the test plugin's list of events.
    pub(crate) const EMIT: u32 = 6;
    /// CLAP: each block writes two notes and their ends as MIDI messages.
    pub(crate) const MIDI_NOTES: u32 = 7;
    /// A block never returns.
    pub(crate) const HANG: u32 = 8;
    pub(crate) const REFUSE_PROCESS: u32 = 1 << 18;
    /// Each note of the input comes out an octave up: notes of the plugin's own.
    pub(crate) const ECHO: u32 = 9;
    /// The tail the plugin reports never ends.
    pub(crate) const TAIL_INFINITE: u32 = 1 << 4;
    /// The plugin refuses `f64`.
    pub(crate) const NO_F64: u32 = 1 << 12;
    /// `Gain` cannot be automated.
    pub(crate) const MANUAL_GAIN: u32 = 1 << 28;
}

/// `Gain`, -12 to 0 dB; it can be modulated in CLAP.
pub(crate) const GAIN: u32 = 0;
const METER: u32 = 2;
const HIDDEN: u32 = 3;
/// Its value, of 255, tells the plugin what to do.
const SCRIPT: u32 = 4;
/// Of 255, the script value from which the controller refuses to load a state.
const REFUSE_CONTROLLER_LOAD: f64 = 44.0 / 255.0;
/// Of 255, the script value from which the plugin's window makes a gesture on `Gain`.
const EDIT_GESTURE: f64 = 24.0 / 255.0;
/// Of 255, the script value with which the plugin loads no state.
const REFUSE_LOAD: f64 = 43.0 / 255.0;
/// Restored as its value, of 255, this makes the plugin ask for a restart.
const ASK_RESTART: f64 = 1.0 / 255.0;
/// And this makes it say its latency changed.
const ASK_LATENCY: f64 = 2.0 / 255.0;
/// CLAP: the plugin calls `request_process`.
const ASK_PROCESS: f64 = 14.0 / 255.0;
/// CLAP: the plugin has port configurations.
const OFFER_PORT_CONFIGS: f64 = 103.0 / 255.0;
/// Has the test plugin flag more of its parameters, one of them as its bypass.
pub(crate) const EXTRA_FLAGS: f64 = 70.0 / 255.0;
/// Told the track, the plugin changes `Gain` and says its values changed.
pub(crate) const VALUES_AT_TRACK: f64 = 101.0 / 255.0;
/// CLAP: `process` answers `CLAP_PROCESS_SLEEP` from then on.
const STATUS_SLEEP: f64 = 84.0 / 255.0;
/// The frames of the tail the test plugin reports.
const TAIL: usize = 8191;
const BLOCK: usize = 64;
/// The blocks, and the notes, of the cases that look for a collision with the plugin's work.
const BLOCKS_APART: u64 = 300;
const NOTES_PLAYED: u64 = 100;

type Run = fn(&App, Hosting);

/// Each case by its name.
macro_rules! cases {
    ($($(#[$attr:meta])* $run:ident),* $(,)?) => {
        [$($(#[$attr])* (stringify!($run), $run as Run)),*]
    };
}

pub(crate) fn trials(app: &App) -> Vec<Trial> {
    let every_hosting = cases![
        a_note_off_past_the_plugins_room_comes_in_the_next_block,
        a_count_of_the_nodes_is_not_counted_again_after_a_restart,
        a_plugin_that_is_not_taken_is_handed_back,
        a_plugin_handed_over_is_saved_with_its_file,
        a_load_that_fails_says_which_file,
        a_restore_that_fails_halfway_leaves_the_apps_values,
        a_restore_replaces_a_value_of_a_refused_block,
        more_values_than_a_block_takes_are_there_before_the_first,
        a_write_made_while_a_plugin_is_loaded_again_is_kept,
        a_restore_asked_while_a_plugin_is_loaded_again_is_kept,
        a_restore_that_fails_on_the_ports_keeps_what_was_written,
        a_restore_the_plugin_refuses_keeps_what_was_written,
        an_edit_not_yet_taken_does_not_undo_a_later_write,
        a_value_the_plugin_no_longer_has_is_left_out,
        a_reset_for_overflow_ends_the_notes_on_the_wires,
        the_events_thrown_away_at_a_reset_are_counted,
        a_control_input_moves_its_parameter,
        a_cell_keeps_its_value_when_the_plugin_is_read_under_a_signal,
        a_control_that_is_refused_is_an_error,
        notes_reach_the_plugin_at_their_frames,
        sysex_reaches_the_plugin_whole,
        a_cut_system_exclusive_message_is_lost_input,
        the_plugins_events_reach_the_graph,
        what_the_plugin_sounds_is_released,
        the_plugin_is_told_the_transport,
        a_queued_change_is_told_on_its_frame,
        a_block_takes_a_full_queue_of_changes,
        a_transport_of_another_rate_is_refused_and_one_published_later_is_not_told,
        the_plugin_is_told_that_the_host_records,
        one_recording_value_reaches_every_node,
        a_write_of_recording_wakes_a_plugin_at_rest,
        the_steady_time_never_goes_back,
        a_failed_block_is_silent_and_counted,
        another_configuration_is_refused,
        a_plugin_at_rest_is_woken,
        a_plugin_at_rest_that_asks_for_a_block_gets_one,
        a_selected_port_configuration_asks_for_a_new_node,
        a_layout_switches_a_port_and_is_kept,
        a_plugin_without_f64_plays_in_an_f64_graph,
        the_notes_of_an_input_that_went_silent_are_ended,
        messages_without_an_event_are_counted,
        messages_of_other_groups_are_counted,
        a_second_instance_renders_offline_while_the_first_plays,
        a_plugin_that_is_loaded_again_plays_on_in_its_node,
        a_restore_wakes_a_node_at_rest,
        a_reload_ends_the_held_notes,
        the_notes_of_a_plugin_that_was_dropped_are_ended,
        a_note_off_without_room_is_sent_later,
        a_restart_goes_on_in_the_node_it_has,
        a_new_latency_asks_for_a_new_node,
        a_latency_that_comes_back_is_another_node_version,
        a_dropped_handle_leaves_a_node_of_a_server_playing,
        a_write_is_in_the_state_saved_with_no_block_run,
        a_restore_puts_the_values_into_the_cells,
        only_what_can_be_changed_is_listed,
        a_saved_plugin_is_loaded_as_it_was,
        what_another_plugin_saved_is_an_error,
        each_load_is_a_plugin_of_its_own,
        each_time_the_plugin_says_its_values_changed_is_told_once,
        a_restore_under_a_silent_node_settles,
        a_placeholder_stands_in_for_a_plugin,
        a_loaded_plugin_has_the_saved_values_in_its_first_block,
        a_restored_plugin_has_the_saved_values_in_its_first_block,
        a_plugin_loaded_again_has_its_values_in_its_first_block,
        a_bypass_is_saved_and_brought_back,
        a_state_that_is_not_current_does_not_undo_the_bypass,
        the_later_of_two_ways_to_bypass_wins,
        a_moved_plugin_is_loaded_from_its_new_path,
        saves_beside_writes_all_come_back,
        a_restore_never_plays_the_state_alone,
        a_save_leaves_a_driven_parameter_as_it_sounds,
        a_restore_brings_back_the_ports_it_was_saved_with,
        a_plugin_that_could_not_restart_is_saved_after_it_ended,
        a_placeholder_passes_no_input_but_the_main_one,
        #[cfg(feature = "serde")]
        a_saved_plugin_is_read_as_it_was_written,
    ];
    let of_the_model: [(&str, Run); 1] = [(
        "the_newest_writer_of_a_value_wins",
        model::the_newest_writer_of_a_value_wins,
    )];
    // A CLAP plugin says itself when it is done.
    let with_a_tail_alone = cases![
        a_new_tail_is_taken_at_a_restart,
        a_note_down_in_one_of_two_groups_is_down,
        a_key_struck_twice_is_down_until_both_notes_end
    ];
    let of_clap_alone = cases![
        a_note_a_clap_plugin_writes_as_midi_ends,
        a_preset_replaces_what_was_written_before_it
    ];
    #[cfg(target_os = "linux")]
    let of_linux = cases![
        the_work_rests_once_the_server_ended,
        a_plugin_is_saved_with_no_queue_served
    ];
    #[cfg(not(target_os = "linux"))]
    let of_linux: [(&str, Run); 0] = [];
    // These stop the process of their server, so each runs alone.
    #[cfg(target_os = "linux")]
    let that_stop_their_server = cases![
        a_plugin_that_does_not_answer_holds_up_no_call,
        the_silent_blocks_of_a_restart_are_counted,
        an_export_counts_the_silent_blocks_of_a_restart,
        a_silent_block_while_values_are_given_is_counted,
        no_note_hangs_where_kept_events_pass_the_plugins_room,
        a_node_that_no_longer_plays_drops_what_it_kept,
        a_restart_whose_server_ends_answers_its_calls,
        the_kept_events_of_a_removed_node_are_counted,
        the_kept_events_of_a_server_that_ended_are_counted,
        a_value_a_block_did_not_process_is_saved,
        an_answer_asked_for_before_a_restore_does_not_undo_it,
        a_value_of_a_block_that_is_running_is_saved_beside_the_state,
        a_note_of_a_block_during_a_restore_is_played_after_it,
        the_last_handle_ends_the_process_of_its_server
    ];
    #[cfg(not(target_os = "linux"))]
    let that_stop_their_server: [(&str, Run); 0] = [];
    // A VST 3 plugin records no call for a flush that has nothing for it.
    let of_clap_in_a_server = cases![
        a_value_set_with_no_node_is_flushed,
        a_change_after_a_block_and_a_save_reaches_the_cell
    ];
    let in_a_server = cases![
        a_late_block_is_silent_and_counted,
        a_node_without_a_limit_waits_about_a_block,
        a_late_block_with_a_change_is_one_lost_block,
        a_limit_without_end_waits_for_the_block,
        the_notes_of_a_server_that_ended_are_ended,
        a_server_that_ended_is_silence,
        a_plugin_is_loaded_again_after_its_server_ended,
        what_is_asked_after_the_queue_closed_is_answered,
        an_ended_plugin_is_still_saved,
        a_restored_state_is_what_an_ended_plugin_is_saved_with,
        a_write_after_a_restore_was_asked_for_wins,
        a_write_taken_by_a_block_before_a_queued_restore_ran_wins,
        a_bypass_of_a_node_not_yet_rendered_is_told,
        a_write_after_two_queued_restores_wins,
        waiting_for_an_event_says_whether_more_can_come,
        a_restore_never_made_keeps_what_was_written,
        the_values_of_a_replaced_restore_do_not_win,
        a_bypass_is_kept_when_a_plugin_that_ended_is_loaded_again,
        a_save_follows_a_restore_that_is_queued,
        a_plugin_runs_in_a_process_it_starts,
        no_block_is_lost_to_the_work,
        a_write_waits_for_the_next_block_of_a_node,
        an_offline_render_loses_no_block_to_the_work,
        no_note_hangs_while_values_are_written,
        the_events_of_a_restart_are_played_after_it,
        a_plugin_says_that_it_restarts,
    ];
    let mut trials = Vec::new();
    for hosting in Hosting::all() {
        let more = in_a_server
            .iter()
            .chain(&of_linux)
            .filter(|_| hosting.in_server);
        let tail_alone = hosting.format != Format::Clap;
        let more = more.chain(&of_the_model);
        let more = more.chain(with_a_tail_alone.iter().filter(|_| tail_alone));
        let more = more.chain(of_clap_alone.iter().filter(|_| !tail_alone));
        let more = more.chain(
            of_clap_in_a_server
                .iter()
                .filter(|_| !tail_alone && hosting.in_server),
        );
        trials.extend(
            every_hosting
                .iter()
                .chain(more)
                .map(|&(name, run)| trial(app, hosting, name, run)),
        );
        trials.extend(
            that_stop_their_server
                .iter()
                .filter(|_| hosting.in_server)
                .map(|&(name, run)| trial_of(app, hosting, name, Runs::Alone, run)),
        );
    }
    trials
}

pub(crate) fn trial(
    app: &App,
    hosting: Hosting,
    name: &str,
    run: impl FnOnce(&App, Hosting) + Send + 'static,
) -> Trial {
    trial_of(app, hosting, name, Runs::Beside, run)
}

fn trial_of(
    app: &App,
    hosting: Hosting,
    name: &str,
    runs: Runs,
    run: impl FnOnce(&App, Hosting) + Send + 'static,
) -> Trial {
    let app = app.clone();
    app::trial(format!("{hosting}::{name}"), runs, move || {
        run(&app, hosting)
    })
}

pub(crate) fn case(hosting: Hosting, word: u32) -> Case {
    Case {
        hosting,
        word,
        inputs: Vec::new(),
        transport: Publisher::new(Song::Stopped.transport()),
        recording: None,
        mode: ProcessMode::Realtime,
        limit: LIMIT,
        own_server: false,
        groups: GroupsSpanned::MIN,
        out_events: 2048,
        in_events: 2048,
        saved: None,
        new_process: false,
        script_value: 0.0,
        param_changes: None,
        file: None,
    }
}

/// A prepared node, driven block after block.
pub(crate) struct Player<F: Float> {
    rig: NodeRig<F>,
    frame: u64,
    /// Whether every audio input is silent, marked as the renderer marks an unwired one.
    silent: bool,
}

impl<F: Float> Player<F> {
    pub(crate) fn new(node: &mut PluginNodeOf<F>) -> Self {
        Self::with_config(node, RenderConfig::default())
    }

    fn with_config(node: &mut PluginNodeOf<F>, config: RenderConfig) -> Self {
        let mut rig = NodeRig::prepare(node, config).expect("the node prepares");
        rig.honour_idle(true);
        Self {
            rig,
            frame: 0,
            silent: true,
        }
    }

    /// Runs a block with these events, and returns the first channel of the main output.
    pub(crate) fn play(&mut self, events: &[Timed<Ump>]) -> Vec<f64> {
        if self.silent {
            self.silence();
        }
        if let Ok([port]) = self.rig.declaration().event_inputs().indices::<1>() {
            let slots = self.rig.event_input_mut(port);
            slots.clear();
            let mut block = slots.events_mut(Samples::new(BLOCK));
            for &event in events {
                block.push(event).expect("room for the event");
            }
        }
        self.run();
        self.output()
    }

    fn run(&mut self) {
        let output = OutputFrame::new(
            Frame::new(self.frame),
            Alignment::new(Samples::ZERO),
            Arrival::new(Samples::ZERO),
        );
        self.rig
            .run(Samples::new(BLOCK), output)
            .expect("the block runs");
        assert_eq!(self.rig.panic_message(), None);
        self.frame += BLOCK as u64;
    }

    fn output(&self) -> Vec<f64> {
        let port = self
            .rig
            .declaration()
            .audio_outputs()
            .iter()
            .next()
            .expect("an output")
            .0;
        let planes = self.rig.audio_output(port);
        let plane = planes.plane(0);
        plane[..BLOCK].iter().map(|&x| x.into()).collect()
    }

    fn silence(&mut self) {
        let ports: Vec<_> = self
            .rig
            .declaration()
            .audio_inputs()
            .iter()
            .map(|(port, _)| port)
            .collect();
        for port in ports {
            self.rig.silence_audio_input(port);
        }
    }

    /// The notes and controllers of the last block at the first event output: the frame, the channel and the message.
    fn notes_out(&self) -> Vec<(usize, u8, (&'static str, u8))> {
        let ports = self.rig.declaration().event_outputs();
        let output = ports.iter().next().expect("an output").0;
        let events = self.rig.event_output(output).events(Samples::new(BLOCK));
        let read = |event: Timed<&Ump>| {
            let Ok(Message::Midi2ChannelVoice(address, voice)) = event.value.decode() else {
                return None;
            };
            let what = match voice {
                ChannelVoice::NoteOn { note, .. } => ("on", note.get()),
                ChannelVoice::NoteOff { note, .. } => ("off", note.get()),
                ChannelVoice::ControlChange { controller, .. } => ("control", controller.get()),
                _ => return None,
            };
            Some((event.offset.get(), address.channel.get(), what))
        };
        events.iter().filter_map(read).collect()
    }

    /// The velocities of the last block's Note Offs at the first event output.
    fn release_velocities(&self) -> Vec<Velocity> {
        let ports = self.rig.declaration().event_outputs();
        let output = ports.iter().next().expect("an output").0;
        let events = self.rig.event_output(output).events(Samples::new(BLOCK));
        let velocity = |event: Timed<&Ump>| match event.value.decode() {
            Ok(Message::Midi2ChannelVoice(_, ChannelVoice::NoteOff { velocity, .. })) => {
                Some(velocity)
            }
            _ => None,
        };
        events.iter().filter_map(velocity).collect()
    }

    /// Runs silent blocks until the node is skipped, `most` at most, and returns how many ran before.
    fn rest(&mut self, most: usize) -> Option<usize> {
        (0..most).find(|_| {
            self.play(&[]);
            self.rig.is_skipped()
        })
    }
}

fn note(message: ChannelVoice) -> Ump {
    midi2_ump(first_address(), message)
}

/// The sum of the value and the signal goes to the plugin alone, and is not what is kept.
fn a_cell_keeps_its_value_when_the_plugin_is_read_under_a_signal(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    case.inputs = vec![(GAIN, 0.5)];
    let Made {
        mut node,
        plugin,
        control_inputs: controls,
        cells,
        ..
    } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    player.silent = false;
    player.rig.audio_input_mut(controls[0]).plane_mut(0)[..BLOCK].fill(0.25);
    player.play(&[]);
    // A restart reads every value of the plugin.
    let layout = app.activation(plugin).layout().clone();
    app.set_layout(plugin, layout).expect("the same layout");
    for _ in 0..3 {
        player.play(&[]);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(cells[0].load(), normalized(0.5));
    // A VST 3 state has the sum, so the saved value goes over it.
    let saved = app.save(plugin);
    app.drop_plugin(plugin);
    case.saved = Some(saved);
    case.inputs.clear();
    let loaded = app.load::<f32>(&case);
    let cell = app.find(loaded, hosting.param(GAIN)).expect("a gain");
    assert_eq!(cell.load(), normalized(0.5));
}

fn a_control_input_moves_its_parameter(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    case.inputs = vec![(GAIN, 0.5)];
    let Made {
        mut node,
        plugin,
        control_inputs: controls,
        cells,
        ..
    } = app.make::<f32>(&case);
    let value = cells[0].clone();
    let mut player = Player::new(&mut node);
    // -12 dB plus the value of 12 dB.
    assert_eq!(player.play(&[]), [-6.0; BLOCK]);

    player.silent = false;
    // A quarter of the range from frame 32 of the block on.
    player.rig.audio_input_mut(controls[0]).plane_mut(0)[..BLOCK]
        .iter_mut()
        .enumerate()
        .for_each(|(frame, x)| *x = if frame < 32 { 0.0 } else { 0.25 });
    let moved = player.play(&[]);
    assert_eq!(moved[..32], [-6.0; 32]);
    let modulated = hosting.format == Format::Clap;
    // The test plugin records a modulation and does not apply it.
    assert_eq!(moved[32..], [if modulated { -6.0 } else { -3.0 }; 32]);

    player
        .rig
        .audio_input_mut(controls[0])
        .plane_mut(0)
        .fill(0.25);
    player.play(&[]);

    player.silent = true;
    value.store(normalized(0.25));
    assert_eq!(player.play(&[]), [-9.0; BLOCK]);

    drop(player);
    let saved = app.finish(plugin);
    let modulations: Vec<_> = saved
        .of(Kind::Modulation)
        .map(|record| (record.id, record.value))
        .collect();
    let offsets: Vec<_> = saved
        .of(Kind::ModulationAt)
        .map(|record| record.value)
        .collect();
    if modulated {
        // A quarter of 12 dB, again in the next block, then none of it.
        assert_eq!(modulations, [(GAIN, 3.0), (GAIN, 3.0), (GAIN, 0.0)]);
        assert_eq!(offsets, [32.0, 0.0, 0.0]);
    } else {
        assert_eq!(modulations, []);
    }
}

fn a_control_that_is_refused_is_an_error(app: &App, hosting: Hosting) {
    let refused = |ids: &[u32]| {
        let mut case = case(hosting, word::HALVE);
        case.inputs = ids.iter().map(|&id| (id, 0.0)).collect();
        app.try_make::<f32>(&case)
            .err()
            .expect("the control is refused")
    };
    // `Meter` is read-only.
    let error = refused(&[2]);
    assert!(
        matches!(error, NodeError::Refused { id, .. } if id == hosting.param(2)),
        "{error}"
    );
    // The plugin has no parameter 99.
    let error = refused(&[99]);
    assert_eq!(error, NodeError::NotAParameter(hosting.param(99)));
    // A CLAP parameter can be modulated and not automated; no other can be modulated.
    let mut manual = case(hosting, word::HALVE | word::MANUAL_GAIN);
    manual.inputs = vec![(GAIN, 0.0)];
    let taken = app.try_make::<f32>(&manual).is_ok();
    assert_eq!(taken, hosting.format == Format::Clap);
    let error = refused(&[GAIN, GAIN]);
    assert_eq!(error, NodeError::AlreadyAnInput(hosting.param(GAIN)));
}

fn notes_reach_the_plugin_at_their_frames(app: &App, hosting: Hosting) {
    let Made { mut node, .. } = app.make::<f32>(&case(hosting, word::NOTES));
    let mut player = Player::new(&mut node);
    let first = player.play(&[timed(10, note(note_on(60, 0x8000)))]);
    assert_eq!(first[..10], [0.0; 10]);
    assert_eq!(first[10..], [60.0; BLOCK - 10]);
    let second = player.play(&[timed(3, note(note_off(60)))]);
    assert_eq!(second[..3], [60.0; 3]);
    assert_eq!(second[3..], [0.0; BLOCK - 3]);
}

fn sysex_reaches_the_plugin_whole(app: &App, hosting: Hosting) {
    let Made {
        mut node,
        plugin,
        losses,
        ..
    } = app.make::<f32>(&case(hosting, word::HALVE));
    let mut player = Player::new(&mut node);
    let bytes: Vec<u8> = [0xF0].into_iter().chain(1..=20).chain([0xF7]).collect();
    let message = sysex7::Message::try_from(&bytes[..]).expect("a message");
    let packets: Vec<_> = message.packets(Group::MIN).collect();
    // Four packets, the last two in the next block.
    let at = |packets: &[Ump]| {
        packets
            .iter()
            .map(|&packet| timed(7, packet))
            .collect::<Vec<_>>()
    };
    player.play(&at(&packets[..2]));
    player.play(&at(&packets[2..]));
    drop(player);
    let saved = app.finish(plugin);
    assert_eq!(
        saved
            .of(Kind::SysEx)
            .map(|record| record.value)
            .collect::<Vec<_>>(),
        [22.0]
    );
    let recorded: Vec<u8> = saved
        .of(Kind::SysExBytes)
        .flat_map(|record| {
            record
                .id
                .to_le_bytes()
                .into_iter()
                .take(record.value as usize)
        })
        .collect();
    assert_eq!(recorded, bytes);
    assert!(system_exclusive(&bytes[1..21]).eq(recorded));
    assert_eq!(losses.input.get(), Losses::ZERO);
}

fn the_plugins_events_reach_the_graph(app: &App, hosting: Hosting) {
    let Made { mut node, .. } = app.make::<f32>(&case(hosting, word::EMIT));
    let mut player = Player::new(&mut node);
    player.play(&[]);
    let got = player.notes_out();
    // The first of the test plugin's `emit_events`, by its documentation; channels count from 0.
    assert_eq!(
        got,
        [
            (0, 1, ("on", 60)),
            (0, 1, ("on", 61)),
            (1, 2, ("control", 74)),
            (2, 1, ("off", 61))
        ]
    );
}

fn a_note_a_clap_plugin_writes_as_midi_ends(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::MIDI_NOTES);
    case.own_server = true;
    let Made {
        mut node, plugin, ..
    } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    player.play(&[]);
    // The test plugin's `Mode::MidiNotes`: key 60 is released by a Note On of velocity 0, key 61 by a Note Off.
    assert_eq!(
        player.notes_out(),
        [
            (0, 1, ("on", 60)),
            (1, 1, ("on", 61)),
            (2, 1, ("off", 60)),
            (3, 1, ("off", 61))
        ]
    );
    // Neither is left sounding, so a plugin that goes away has no note to be ended for it.
    end_plugin(app, hosting, plugin);
    player.play(&[]);
    assert_eq!(player.notes_out(), []);
}

fn what_the_plugin_sounds_is_released(app: &App, hosting: Hosting) {
    let case = case(hosting, word::EMIT);
    let make = || Box::new(app.make::<f32>(&case).node) as Box<dyn Node<f32>>;
    let released = releases_what_it_sounds(make, &[], 4);
    // Each block starts key 60 and never ends it.
    assert_eq!(released.over_the_wire, 5);
}

/// Whether the plugin was told the song plays, and whether the host records, in each block it recorded.
fn told_states(format: Format, saved: &Saved) -> Vec<(bool, bool)> {
    // The bits of each format's flags: CLAP's `IS_PLAYING` and `IS_RECORDING`, VST 3's `kPlaying` and `kRecording`,
    // and `AUHostTransportStateFlags`' moving and recording.
    let (playing, recording) = match format {
        Format::Clap => (1 << 4, 1 << 5),
        Format::Au => (1 << 1, 1 << 2),
        _ => (1 << 1, 1 << 3),
    };
    let told = saved
        .records
        .iter()
        .filter(|record| record.kind == Kind::Transport);
    told.map(|record| (record.id & playing != 0, record.id & recording != 0))
        .collect()
}

fn the_plugin_is_told_that_the_host_records(app: &App, hosting: Hosting) {
    let recording = Param::new(false);
    let mut playing = case(hosting, word::HALVE);
    playing.transport = Publisher::new(Song::Loop.transport());
    playing.recording = Some(recording.clone());
    let stopped = Case {
        transport: Publisher::new(Song::Stopped.transport()),
        ..playing.clone()
    };
    // A node that is handed no value.
    let without = Case {
        recording: None,
        ..playing.clone()
    };
    for (case, song) in [(playing, true), (stopped, false), (without, true)] {
        let handed = case.recording.is_some();
        recording.store(false);
        let Made {
            mut node, plugin, ..
        } = app.make::<f32>(&case);
        let mut player = Player::new(&mut node);
        // Sound, so that the plugin is called in each block.
        player.silent = false;
        for on in [false, true, false] {
            recording.store(on);
            player.play(&[]);
        }
        drop(player);
        let told = told_states(hosting.format, &app.finish(plugin));
        assert_eq!(told, [(song, false), (song, handed), (song, false)]);
    }
}

fn one_recording_value_reaches_every_node(app: &App, hosting: Hosting) {
    let recording = Param::new(false);
    let mut case = case(hosting, word::HALVE);
    case.recording = Some(recording.clone());
    let mut first = app.make::<f32>(&case);
    let mut one = Player::new(&mut first.node);
    one.silent = false;
    one.play(&[]);
    recording.store(true);
    // Made in the middle of a take.
    let mut second = app.make::<f32>(&case);
    let mut two = Player::new(&mut second.node);
    two.silent = false;
    one.play(&[]);
    two.play(&[]);
    recording.store(false);
    one.play(&[]);
    two.play(&[]);
    drop((one, two));
    let records = |plugin| {
        let told = told_states(hosting.format, &app.finish(plugin));
        told.into_iter()
            .map(|(_, records)| records)
            .collect::<Vec<_>>()
    };
    assert_eq!(records(first.plugin), [false, true, false]);
    assert_eq!(records(second.plugin), [true, false]);
}

fn a_write_of_recording_wakes_a_plugin_at_rest(app: &App, hosting: Hosting) {
    let recording = Param::new(false);
    let mut case = case(hosting, word::HALVE);
    case.recording = Some(recording.clone());
    let (mut player, _) = at_rest(app, hosting, &case);
    for on in [true, false] {
        player.play(&[]);
        assert!(player.rig.is_skipped(), "it rests before {on}");
        recording.store(on);
        player.play(&[]);
        assert!(!player.rig.is_skipped(), "it is called for {on}");
        assert!(player.rest(2 * TAIL / BLOCK).is_some(), "it rests again");
    }
}

/// The fields of the last transport the plugin was told.
fn last_transport(saved: &Saved) -> Vec<(u32, f64)> {
    let at = saved
        .records
        .iter()
        .rposition(|record| record.kind == Kind::Transport);
    let fields = &saved.records[at.expect("a transport") + 1..];
    fields
        .iter()
        .take_while(|record| record.kind == Kind::TransportValue)
        .map(|record| (record.id, record.value))
        .collect()
}

fn the_plugin_is_told_the_transport(app: &App, hosting: Hosting) {
    // 120 BPM at 48 kHz: 24 000 frames a beat, in a loop from beat 0.25 to beat 1.5.
    let mut case = case(hosting, word::HALVE);
    case.transport = Publisher::new(Song::Loop.transport());
    let Made {
        mut node, plugin, ..
    } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    // The first pass ends at beat 1.5, frame 36 000. 6000 frames later the song is at beat 0.5.
    player.frame = 42_000;
    player.play(&[]);
    drop(player);
    let told = last_transport(&app.finish(plugin));
    // CLAP counts beats and seconds in units of 2^-31.
    let fixed = f64::from(1_u32 << 31);
    let want = match hosting.format {
        Format::Clap => vec![
            (field::TEMPO, 120.0),
            (field::BEATS, 0.5 * fixed),
            (field::LOOP_START_BEATS, 0.25 * fixed),
            (field::LOOP_END_BEATS, 1.5 * fixed),
            (field::SECONDS, 0.25 * fixed),
        ],
        _ => vec![
            (field::TEMPO, 120.0),
            (field::BEATS, 0.5),
            (field::LOOP_START_BEATS, 0.25),
            (field::LOOP_END_BEATS, 1.5),
            (field::PROJECT_SAMPLES, 12_000.0),
        ],
    };
    for (id, value) in want {
        let got = told
            .iter()
            .find(|&&(field, _)| field == id)
            .map(|&(_, value)| value);
        assert_eq!(got, Some(value), "field {id} of {told:?}");
    }
}

fn a_queued_change_is_told_on_its_frame(app: &App, hosting: Hosting) {
    let mut machine = Machine::new(Song::Stopped.transport());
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
    let mut case = case(hosting, word::NOTES);
    case.transport = Publisher::new(machine.transport().clone());
    let Made {
        mut node,
        plugin,
        losses,
        ..
    } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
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
    let saved = app.finish(plugin);
    let of = |kind| {
        saved
            .of(kind)
            .map(|record| record.value)
            .collect::<Vec<_>>()
    };
    // The calls start on the frames of the changes, and what is told of the song changes there.
    assert_eq!(of(Kind::Block), [0.0, 20.0, 50.0]);
    let playing: Vec<_> = told_states(hosting.format, &saved)
        .into_iter()
        .map(|told| told.0)
        .collect();
    assert_eq!(playing, [false, true, false]);
    assert_eq!(losses.blocks.get(), Losses::ZERO);
}

fn a_block_takes_a_full_queue_of_changes(app: &App, hosting: Hosting) {
    let mut machine = Machine::new(Song::Loop.transport());
    for k in 1..=Machine::CAPACITY as u64 {
        let seek = Command::Seek {
            to: Beat::new(k as f64),
            at: At::Frame(Frame::new(k)),
        };
        machine.command(seek, Frame::ZERO).expect("a command");
    }
    let mut case = case(hosting, word::HALVE);
    case.transport = Publisher::new(machine.transport().clone());
    let Made {
        mut node,
        plugin,
        losses,
        ..
    } = app.make::<f32>(&case);
    Player::new(&mut node).play(&[]);
    let saved = app.finish(plugin);
    let starts: Vec<_> = saved.of(Kind::Block).map(|record| record.value).collect();
    let want: Vec<_> = (0..=Machine::CAPACITY).map(|frame| frame as f64).collect();
    assert_eq!(starts, want);
    assert_eq!(losses.blocks.get(), Losses::ZERO);
}

/// [`Song::Loop`]'s transport at 120 BPM, or one at `tempo` that counts frames at 44.1 kHz.
fn at_44100(tempo: f64) -> Transport {
    let tempo = TempoMap::constant(Bpm::new(tempo).expect("a tempo"));
    let max_block = Samples::new(BLOCK);
    Transport::new(tempo, Default::default(), SampleRate::HZ_44100, max_block)
        .with_playback(Playback::Playing {
            since: Frame::ZERO,
            from: Beat::ZERO,
        })
        .expect("a finite beat")
}

fn a_transport_of_another_rate_is_refused_and_one_published_later_is_not_told(
    app: &App,
    hosting: Hosting,
) {
    let mut case = case(hosting, word::HALVE);
    case.transport = Publisher::new(at_44100(90.0));
    let Made {
        mut node,
        plugin,
        losses,
        ..
    } = app.make::<f32>(&case);
    let error = NodeRig::prepare(&mut node, RenderConfig::default()).expect_err("a refusal");
    let error = error.to_string();
    assert!(
        error.contains("44100 Hz") && error.contains("48000 Hz"),
        "{error}"
    );
    // The refusal kept the processor.
    case.transport.publish(Song::Loop.transport());
    let mut player = Player::new(&mut node);
    player.silent = false;
    player.frame = 12_000;
    player.play(&[]);
    case.transport.publish(at_44100(90.0));
    player.play(&[]);
    assert_eq!(losses.transport.get(), Losses::refused(1));
    drop(player);
    let saved = app.finish(plugin);
    let playing = told_states(hosting.format, &saved)
        .into_iter()
        .map(|(playing, _)| playing)
        .collect::<Vec<_>>();
    // Stopped, at the tempo and the beat of the block before: beat 0.5.
    assert_eq!(playing, [true, false]);
    let told = last_transport(&saved);
    let beats = match hosting.format {
        Format::Clap => 0.5 * f64::from(1_u32 << 31),
        _ => 0.5,
    };
    for (id, want) in [(field::TEMPO, 120.0), (field::BEATS, beats)] {
        let got = told
            .iter()
            .find(|&&(field, _)| field == id)
            .map(|&(_, value)| value);
        assert_eq!(got, Some(want), "field {id} of {told:?}");
    }
}

fn the_steady_time_never_goes_back(app: &App, hosting: Hosting) {
    let Made {
        mut node,
        plugin,
        losses,
        ..
    } = app.make::<f32>(&case(hosting, word::HALVE));
    let mut player = Player::new(&mut node);
    player.frame = 1000;
    player.play(&[]);
    // The graph's frame goes back when a latency elsewhere falls, and on by more than a block when a node was skipped.
    player.frame = 900;
    player.play(&[]);
    player.frame = 5000;
    player.play(&[]);
    drop(player);
    let saved = app.finish(plugin);
    let times: Vec<_> = saved
        .of(Kind::Block)
        .filter(|record| record.id == 64)
        .map(|record| record.value)
        .collect();
    assert_eq!(times, [1000.0, 1064.0, 5000.0]);
    assert_eq!(losses.blocks.get(), Losses::ZERO);
}

fn a_failed_block_is_silent_and_counted(app: &App, hosting: Hosting) {
    let made = app.make::<f32>(&case(hosting, word::HALVE | word::REFUSE_PROCESS));
    let Made {
        mut node, losses, ..
    } = made;
    let mut player = Player::new(&mut node);
    for blocks in 1..=3 {
        assert_eq!(player.play(&[]), [0.0; BLOCK]);
        assert_eq!(losses.blocks.get().total(), blocks);
    }
}

fn another_configuration_is_refused(app: &App, hosting: Hosting) {
    let Made { mut node, .. } = app.make::<f32>(&case(hosting, word::HALVE));
    let config = RenderConfig::default();
    let (rate, block, mode) = (config.sample_rate(), config.max_block(), config.mode());
    let longer = tutti_buffers::MaxBlock::new(Samples::new(1024)).expect("a block");
    let shorter = tutti_buffers::MaxBlock::new(Samples::new(64)).expect("a block");
    let other = tutti_units::SampleRate::HZ_44100;
    for (config, why) in [
        (RenderConfig::new(other, block, mode), "sample rate"),
        (RenderConfig::new(rate, longer, mode), "longer"),
        (
            RenderConfig::new(rate, block, RenderMode::Offline),
            "offline",
        ),
    ] {
        let error = NodeRig::prepare(&mut node, config).expect_err("a refusal");
        assert!(matches!(error, PrepareError::Failed(_)));
        assert!(error.to_string().contains(why), "{error}");
    }
    // Shorter blocks are what the plugin expects, and the refusals kept the processor.
    NodeRig::prepare(&mut node, RenderConfig::new(rate, shorter, mode)).expect("the node prepares");
}

/// A node at rest over the test plugin, which a CLAP plugin is when it says so and any other after its tail.
fn at_rest(app: &App, hosting: Hosting, case: &Case) -> (Player<f32>, usize) {
    let Made {
        mut node, plugin, ..
    } = app.make::<f32>(case);
    let mut player = Player::new(&mut node);
    let blocks = match hosting.format {
        Format::Clap => {
            app.set(plugin, hosting.param(SCRIPT), STATUS_SLEEP);
            // The block that has the value answers it.
            1
        }
        _ => TAIL.div_ceil(BLOCK),
    };
    assert_eq!(player.rest(2 * TAIL / BLOCK), Some(blocks));
    (player, plugin)
}

fn a_plugin_at_rest_is_woken(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::HALVE);
    case.inputs = vec![(GAIN, 0.5)];
    let (mut player, plugin) = at_rest(app, hosting, &case);
    let value = app.find(plugin, hosting.param(GAIN)).expect("a gain");
    let mut calls_after = |wake: &dyn Fn()| {
        player.play(&[]);
        assert!(player.rig.is_skipped(), "it rests before");
        wake();
        player.play(&[]);
        assert!(!player.rig.is_skipped(), "it is called");
        assert!(player.rest(2 * TAIL / BLOCK).is_some(), "it rests again");
    };
    // `Mode`, which has no control input, and `Gain`, which has.
    calls_after(&|| app.set(plugin, hosting.param(1), 1.0));
    calls_after(&|| value.store(normalized(0.75)));
    calls_after(&|| case.transport.publish(Song::Stopped.transport()));

    let note = [timed(0, note(note_on(60, 0x8000)))];
    player.play(&note);
    assert!(!player.rig.is_skipped(), "an event calls it");
}

/// CLAP `request_process`, which the test plugin calls on its main thread when a state is restored.
/// In process only: there the app's thread takes the request, so the node is at rest when it does.
fn a_plugin_at_rest_that_asks_for_a_block_gets_one(app: &App, hosting: Hosting) {
    if hosting.format != Format::Clap || hosting.in_server {
        return;
    }
    let (mut player, plugin) = at_rest(app, hosting, &case(hosting, word::HALVE));
    app.script(plugin, word::HALVE, ASK_PROCESS);
    // The restore woke it, and gave it another script value: let it sleep again, with the request
    // not yet taken.
    app.set(plugin, hosting.param(SCRIPT), STATUS_SLEEP);
    player.play(&[]);
    assert!(player.rest(2 * TAIL / BLOCK).is_some(), "it rests again");
    player.play(&[]);
    assert!(player.rig.is_skipped(), "it rests before");
    app.wait_for(plugin, |event| {
        matches!(event, PluginEvent::Notice(Notice::ProcessRequested))
    });
    player.play(&[]);
    assert!(!player.rig.is_skipped(), "it is called");
}

/// Waits for the change of ports that asks for a new node.
fn new_ports(app: &App, plugin: usize) {
    let event = app.wait_for(plugin, |event| {
        matches!(event, PluginEvent::NeedsNewNode { .. })
    });
    let PluginEvent::NeedsNewNode { has_new_ports, .. } = event else {
        unreachable!("it was asked for");
    };
    assert!(has_new_ports);
}

/// A new node of `plugin`, driven.
fn play_new_node(app: &App, plugin: usize, case: &Case) -> Vec<f64> {
    let (mut node, _) = app.node::<f32>(plugin, case.node_config()).expect("a node");
    Player::new(&mut node).play(&[])
}

/// CLAP's `audio-ports-config`; VST 3 has no such list.
fn a_selected_port_configuration_asks_for_a_new_node(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    case.script_value = OFFER_PORT_CONFIGS;
    let Made {
        mut node, plugin, ..
    } = app.make::<f32>(&case);
    let configs = app.port_configs(plugin);
    if hosting.format != Format::Clap {
        assert!(configs.is_empty());
        return;
    }
    let before = app.activation(plugin);
    let mut player = Player::new(&mut node);
    assert_eq!(player.play(&[]), [-6.0; BLOCK]);
    let two_outputs = configs.iter().find(|config| config.audio_outputs == 2);
    let two_outputs = two_outputs.expect("a configuration with a second output");
    app.select_port_config(plugin, two_outputs.id)
        .expect("it is selected");
    new_ports(app, plugin);
    assert_eq!(app.activation(plugin).layout().outputs().len(), 2);
    assert_eq!(player.play(&[]), [0.0; BLOCK], "the old node is silent");
    assert_eq!(play_new_node(app, plugin, &case), [-6.0; BLOCK]);

    // A layout of the ports it had does not fit these: refused, and it stays as it is.
    let refused = app.set_layout(plugin, before.layout().clone());
    assert!(refused.is_err());
    assert_eq!(app.activation(plugin).layout().outputs().len(), 2);
    assert_eq!(play_new_node(app, plugin, &case), [-6.0; BLOCK]);
}

fn a_layout_switches_a_port_and_is_kept(app: &App, hosting: Hosting) {
    let case = case(hosting, word::LEVEL);
    let made = app.make::<f32>(&case);
    let Made {
        mut node,
        plugin,
        audio_inputs,
        ..
    } = made;
    let mut player = Player::new(&mut node);
    assert_eq!(player.play(&[]), [-6.0; BLOCK]);
    let layout = app.activation(plugin).layout().clone();
    // The aux input is on by default in the CLAP plugin, and off in the VST 3 one.
    let was_on = layout.inputs()[1].is_some();
    let (channels, ports) = if was_on {
        (None, audio_inputs - 1)
    } else {
        (Some(ChannelMap::MONO), audio_inputs + 1)
    };
    let layout = layout
        .with(Direction::Input, 1, channels)
        .expect("an aux input");
    app.set_layout(plugin, layout.clone())
        .expect("the port is switched");
    new_ports(app, plugin);
    assert_eq!(player.play(&[]), [0.0; BLOCK], "the old node is silent");
    let (mut node, _) = app.node::<f32>(plugin, case.node_config()).expect("a node");
    let mut player = Player::new(&mut node);
    assert_eq!(
        player.rig.declaration().audio_inputs().iter().count(),
        ports
    );
    assert_eq!(player.play(&[]), [-6.0; BLOCK]);

    app.script(plugin, word::LEVEL, ASK_RESTART);
    app.wait_for(plugin, |event| matches!(event, PluginEvent::Restarted));
    assert_eq!(app.activation(plugin).layout(), &layout);
    assert_eq!(player.play(&[]), [-6.0; BLOCK]);
}

/// The test plugin refuses `f64` with this bit of its word.
fn a_plugin_without_f64_plays_in_an_f64_graph(app: &App, hosting: Hosting) {
    let case = case(hosting, word::HALVE | word::NO_F64);
    let Made {
        mut node, plugin, ..
    } = app.make::<f64>(&case);
    assert!(app.is_converted_to_f32(plugin));
    let mut player = Player::new(&mut node);
    player.silent = false;
    let ports: Vec<_> = player
        .rig
        .declaration()
        .audio_inputs()
        .iter()
        .map(|(port, _)| port)
        .collect();
    // Every sample of the main input is 0.5, which an `f32` has exactly.
    let mut input = player.rig.audio_input_mut(ports[0]);
    for plane in input.iter_mut() {
        plane.fill(0.5);
    }
    player.run();
    assert_eq!(player.output(), [0.25; BLOCK]);

    // A restart keeps converting.
    app.script(plugin, word::HALVE | word::NO_F64, ASK_RESTART);
    app.wait_for(plugin, |event| matches!(event, PluginEvent::Restarted));
    player.run();
    assert_eq!(player.output(), [0.25; BLOCK]);
    assert!(app.is_converted_to_f32(plugin));
}

/// An input that sends Active Sensing and then nothing for over 330 ms, as a cable that was
/// pulled.
fn the_notes_of_an_input_that_went_silent_are_ended(app: &App, hosting: Hosting) {
    let Made { mut node, .. } = app.make::<f32>(&case(hosting, word::NOTES));
    let mut player = Player::new(&mut node);
    let sensing: Ump = Message::System(
        tutti_ump::Group::MIN,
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
    assert_eq!(player.play(&[]), [0.0; BLOCK]);

    // And the input plays again.
    assert_eq!(
        player.play(&[timed(0, note(note_on(62, 0x8000)))]),
        [62.0; BLOCK]
    );
}

fn messages_without_an_event_are_counted(app: &App, hosting: Hosting) {
    let Made {
        mut node, losses, ..
    } = app.make::<f32>(&case(hosting, word::HALVE));
    let mut player = Player::new(&mut node);
    let clock = Message::System(
        tutti_ump::Group::MIN,
        system::Message::RealTime(system::RealTime::TimingClock),
    )
    .into();
    player.play(&[timed(0, clock)]);
    assert_eq!(losses.unsupported.get().total(), 1);
    // A controller every format has a way for, or counts as an event that was not taken.
    player.play(&[timed(0, note(control_change(74, 1 << 31)))]);
    assert_eq!(losses.unsupported.get().total(), 1);
}

fn a_new_tail_is_taken_at_a_restart(app: &App, hosting: Hosting) {
    let made = app.make::<f32>(&case(hosting, word::HALVE | word::TAIL_INFINITE));
    let Made {
        mut node, plugin, ..
    } = made;
    let mut player = Player::new(&mut node);
    player.play(&[]);
    assert_eq!(player.rest(2 * TAIL / BLOCK), None, "its tail never ends");
    app.script(plugin, word::HALVE, ASK_RESTART);
    app.wait_for(plugin, |event| matches!(event, PluginEvent::Restarted));
    assert!(player.rest(2 * TAIL / BLOCK).is_some(), "the tail ends now");
}

fn a_restart_goes_on_in_the_node_it_has(app: &App, hosting: Hosting) {
    let Made {
        mut node, plugin, ..
    } = app.make::<f32>(&case(hosting, word::LEVEL));
    let mut player = Player::new(&mut node);
    assert_eq!(player.play(&[]), [-6.0; BLOCK]);
    app.set(plugin, hosting.param(GAIN), 0.25);
    assert_eq!(player.play(&[]), [-9.0; BLOCK]);
    app.script(plugin, word::LEVEL, ASK_RESTART);
    app.wait_for(plugin, |event| matches!(event, PluginEvent::Restarted));
    assert_eq!(player.play(&[]), [-9.0; BLOCK]);
}

fn a_new_latency_asks_for_a_new_node(app: &App, hosting: Hosting) {
    let case = case(hosting, word::LEVEL);
    let Made {
        mut node, plugin, ..
    } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    assert_eq!(player.play(&[]), [-6.0; BLOCK]);
    app.script(plugin, word::DELAY, ASK_LATENCY);
    let event = app.wait_for(plugin, |event| {
        matches!(event, PluginEvent::NeedsNewNode { .. })
    });
    assert!(
        matches!(
            event,
            PluginEvent::NeedsNewNode { latency, has_new_ports: false }
                if latency.get().get() == 137
        ),
        "{event:?}"
    );
    assert_eq!(player.play(&[]), [0.0; BLOCK], "the old node is silent");
    let (mut new, _) = app
        .node::<f32>(plugin, case.node_config())
        .expect("a new node");
    let rig = NodeRig::prepare(&mut new, RenderConfig::default()).expect("it prepares");
    assert_eq!(rig.declaration().latency().get().get(), 137);
}

fn a_latency_that_comes_back_is_another_node_version(app: &App, hosting: Hosting) {
    let case = case(hosting, word::LEVEL);
    let plugin = app.load::<f32>(&case);
    let needs_a_node = |event: &PluginEvent| matches!(event, PluginEvent::NeedsNewNode { .. });
    let (made_for, node) = app.node_versions(plugin);
    assert_eq!(made_for, node);
    let latency = app.activation(plugin).latency();
    app.script(plugin, word::DELAY, ASK_LATENCY);
    app.wait_for(plugin, needs_a_node);
    assert_ne!(app.node_versions(plugin).0, node);
    app.script(plugin, word::LEVEL, ASK_LATENCY);
    app.wait_for(plugin, needs_a_node);
    assert_eq!(app.activation(plugin).latency(), latency);
    let (made_for, new) = app.node_versions(plugin);
    assert_eq!(made_for, new);
    assert_ne!(made_for, node);
}

/// A node keeps a plugin of a server, so the app may drop its handle. A plugin of this process
/// cannot leave its thread, and ends with the handle.
fn a_dropped_handle_leaves_a_node_of_a_server_playing(app: &App, hosting: Hosting) {
    let Made {
        mut node, plugin, ..
    } = app.make::<f32>(&case(hosting, word::LEVEL));
    let mut player = Player::new(&mut node);
    assert_eq!(player.play(&[]), [-6.0; BLOCK]);
    app.drop_plugin(plugin);
    let want = if hosting.in_server { -6.0 } else { 0.0 };
    assert_eq!(player.play(&[]), [want; BLOCK]);
    assert_eq!(player.play(&[]), [want; BLOCK]);
}

fn a_write_is_in_the_state_saved_with_no_block_run(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    let Made { plugin, .. } = app.make::<f32>(&case);
    app.set(plugin, hosting.param(GAIN), 0.25);
    case.saved = Some(app.save(plugin));
    app.drop_plugin(plugin);
    // A plugin loaded with the state has the value, and plays with it.
    let Made {
        mut node, plugin, ..
    } = app.make::<f32>(&case);
    let cell = app.find(plugin, hosting.param(GAIN)).expect("a gain");
    assert_eq!(cell.load(), normalized(0.25));
    assert_eq!(Player::new(&mut node).play(&[]), [-9.0; BLOCK]);
}

/// Its cells and its settings. The test plugin has no bypass, so a saved one is ignored.
fn a_saved_plugin_is_loaded_as_it_was(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    let plugin = app.load::<f32>(&case);
    app.set(plugin, hosting.param(GAIN), 0.25);
    let mut saved = app.save(plugin);
    assert!(saved.is_bypassed == Some(false) && saved.has_current_state);
    // As the plugin says them.
    assert!(
        saved.vendor.is_some() && saved.version.is_some(),
        "{saved:?}"
    );
    let names: Vec<_> = saved.parameters.iter().map(|p| p.name.as_str()).collect();
    assert!(
        names.contains(&"Gain") && !names.contains(&"Meter"),
        "{names:?}"
    );
    app.drop_plugin(plugin);
    saved.is_bypassed = Some(true);
    case.saved = Some(saved.clone());
    let loaded = app.load::<f32>(&case);
    let again = app.save(loaded);
    assert_eq!(again.is_bypassed, Some(false));
    // Whether the plugin had confirmed a value is of the moment of each save.
    let values = |saved: &tutti_nodes_plugin::SavedPlugin| {
        let mut parameters = saved.parameters.clone();
        parameters.iter_mut().for_each(|p| p.is_unconfirmed = false);
        parameters
    };
    assert_eq!(values(&again), values(&saved));
    assert_eq!(again.settings, saved.settings);
    assert_eq!(again.id, saved.id);
    app.restore(loaded, saved);
}

#[cfg(feature = "serde")]
fn a_saved_plugin_is_read_as_it_was_written(app: &App, hosting: Hosting) {
    let plugin = app.load::<f32>(&case(hosting, word::LEVEL));
    app.set(plugin, hosting.param(GAIN), 0.25);
    let saved = app.save(plugin);
    let text = serde_json::to_string(&saved).expect("it is written");
    let read: SavedPlugin = serde_json::from_str(&text).expect("it is read");
    assert_eq!(read, saved);
    app.restore(plugin, read);
}

fn each_load_is_a_plugin_of_its_own(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    case.own_server = hosting.in_server;
    let one = app.load::<f32>(&case);
    let other = app.load::<f32>(&case);
    let [first, second] = [one, other].map(|plugin| app.instance_id(plugin));
    assert!(first < second, "{first:?} {second:?}");
    assert!(app.ids_of_handles(one).iter().all(|&id| id == first));
    assert_eq!(app.plugin_state(one), "Running");

    app.reload(one);
    assert_eq!(app.instance_id(one), first);

    // Loaded as the dropped one was, and at what may be its address: another.
    let saved = app.save(one);
    app.drop_plugin(one);
    case.saved = Some(saved.clone());
    let again = app.load::<f32>(&case);
    assert!(app.instance_id(again) > second);
    let stand_ins = [(), ()].map(|()| app.stand_in(saved.clone(), hosting));
    let [one, other] = stand_ins.map(|plugin| app.instance_id(plugin));
    assert!(app.instance_id(again) < one && one < other);
    let ids = app.ids_of_handles(stand_ins[0]);
    assert!(ids.iter().all(|&id| id == one));
}

/// One event for each time the plugin says its values changed.
fn each_time_the_plugin_says_its_values_changed_is_told_once(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    // Told the track, it moves its `Gain` to .25 and says its values changed.
    case.script_value = VALUES_AT_TRACK;
    let plugin = app.load::<f32>(&case);
    let settle = || {
        let mut events = Vec::new();
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(5));
            events.extend(app.events(plugin));
        }
        events
    };
    settle();
    for _ in 0..3 {
        app.set_track(plugin);
        let events = settle();
        let said = events.iter().filter(|event| {
            matches!(
                event,
                PluginEvent::Notice(Notice::ParamsChanged { values: true, .. })
            )
        });
        let said = said.count();
        let read = events
            .iter()
            .filter(|event| matches!(event, PluginEvent::ValuesRead { .. }));
        assert!(said > 0, "{events:?}");
        assert!((1..=said).contains(&read.count()), "{events:?}");
    }
    let cell = app.find(plugin, hosting.param(GAIN)).expect("a gain");
    assert_eq!(cell.load(), normalized(0.25));
}

/// Its node has the plugin's ports and passes the sound of the main input, and it is saved as it
/// was, whatever was written meanwhile.
fn a_placeholder_stands_in_for_a_plugin(app: &App, hosting: Hosting) {
    let case = case(hosting, word::LEVEL);
    let plugin = app.load::<f32>(&case);
    app.set(plugin, hosting.param(GAIN), 0.25);
    let saved = app.save(plugin);
    let activation = app.activation(plugin);
    let names: Vec<_> = app.controls(plugin).params();
    let names: Vec<_> = names.iter().map(|param| param.name().to_owned()).collect();
    app.drop_plugin(plugin);

    let stand_in = app.stand_in(saved.clone(), hosting);
    assert_eq!(app.plugin_state(stand_in), "Placeholder");
    assert_eq!(app.activation(stand_in).ports(), activation.ports());
    assert_eq!(app.activation(stand_in).layout(), activation.layout());
    let listed = app.controls(stand_in).params();
    let listed: Vec<_> = listed.iter().map(|param| param.name().to_owned()).collect();
    assert_eq!(listed, names);
    let cell = app.find(stand_in, hosting.param(GAIN)).expect("a gain");
    assert_eq!(cell.load(), normalized(0.25));
    cell.store(normalized(0.75));
    assert_eq!(app.save(stand_in), saved);
    assert_eq!(app.restore_error(stand_in, saved), ErrorKind::Gone);

    // With a control input, as the node it replaces had.
    let mut config = case.node_config();
    config.control_inputs = vec![hosting.param(GAIN)];
    let (mut node, inputs) = app.node::<f32>(stand_in, config).expect("a node");
    assert_eq!(inputs.len(), 1);
    let mut player = Player::new(&mut node);
    player.silent = false;
    // Ports are numbered as they are declared: the main input is the first.
    let main = Declaration::new().audio_input(ChannelMap::MONO);
    let mut main_input = player.rig.audio_input_mut(main);
    main_input.plane_mut(0)[..BLOCK].fill(0.5);
    assert_eq!(player.play(&[]), [0.5; BLOCK]);
}

/// It is not loaded or restored into another plugin.
fn what_another_plugin_saved_is_an_error(app: &App, hosting: Hosting) {
    let plugin = app.load::<f32>(&case(hosting, word::LEVEL));
    let mut saved = app.save(plugin);
    saved.id = "clap:another".parse().expect("an id");
    assert_eq!(
        app.restore_error(plugin, saved.clone()),
        ErrorKind::InvalidInput
    );
    // The file has no plugin of that id.
    assert_eq!(app.open(saved, hosting), Err(ErrorKind::NotFound));
}

fn a_restore_puts_the_values_into_the_cells(app: &App, hosting: Hosting) {
    let Made { plugin, .. } = app.make::<f32>(&case(hosting, word::LEVEL));
    let cell = app.find(plugin, hosting.param(GAIN)).expect("a gain");
    app.set(plugin, hosting.param(GAIN), 0.25);
    let state = app.save(plugin);
    app.set(plugin, hosting.param(GAIN), 0.75);
    app.save(plugin);
    app.restore(plugin, state);
    assert_eq!(cell.load(), normalized(0.25));
}

/// One it starts itself: it names it, and nothing else is in it.
fn a_plugin_runs_in_a_process_it_starts(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    let shared = app.load::<f32>(&case);
    case.new_process = true;
    let Made {
        mut node, plugin, ..
    } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    assert_eq!(player.play(&[]), [-6.0; BLOCK]);
    app.kill_its_server(plugin);
    app.wait_for(plugin, |event| matches!(event, PluginEvent::Ended(_)));
    assert_eq!(app.plugin_state(shared), "Running");
    app.reload_in_new_process(plugin);
    assert_eq!(app.plugin_state(plugin), "Running");
    assert_eq!(player.play(&[]), [-6.0; BLOCK]);
}

fn a_late_block_is_silent_and_counted(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::HANG);
    case.limit = Duration::from_millis(1);
    case.own_server = true;
    let Made {
        mut node,
        plugin,
        losses,
        ..
    } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    // The first is late, and the plugin is not done with it when the others come.
    for lost in 1..=3 {
        assert_eq!(player.play(&[]), [0.0; BLOCK]);
        assert_eq!(losses.blocks.get().total(), lost);
    }
    assert_eq!(losses.blocks.get(), Losses::late(1) + Losses::refused(2));
    app.kill_server(plugin);
}

/// A plugin that hangs costs about a block, not half a second.
fn a_node_without_a_limit_waits_about_a_block(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::HANG);
    case.own_server = true;
    let plugin = app.load::<f32>(&case);
    let mut config = case.node_config();
    config.block_timeout = None;
    let (mut node, _) = app.node::<f32>(plugin, config).expect("a node");
    let mut player = Player::new(&mut node);
    let started = Instant::now();
    assert_eq!(player.play(&[]), [0.0; BLOCK]);
    let waited = started.elapsed();
    // The least limit is 5 ms: what is beyond it is room for a loaded machine.
    assert!(waited < Duration::from_millis(150), "{waited:?}");
    assert_eq!(app.losses(plugin).blocks.get(), Losses::late(1));
    app.kill_server(plugin);
}

/// The plugin is not called again in a block it was late in, nor reset, and what comes after the
/// change goes with the next block.
fn a_late_block_with_a_change_is_one_lost_block(app: &App, hosting: Hosting) {
    let mut machine = Machine::new(Song::Stopped.transport());
    // One change in each of two blocks.
    let at = |frame| At::Frame(Frame::new(frame));
    let to = Beat::new(4.0);
    for command in [
        Command::Play { at: at(20) },
        Command::Seek {
            to,
            at: at(BLOCK as u64 + 20),
        },
    ] {
        machine.command(command, Frame::ZERO).expect("a command");
    }
    let mut case = case(hosting, word::HANG);
    case.transport = Publisher::new(machine.transport().clone());
    case.limit = Duration::from_millis(1);
    case.own_server = true;
    let Made {
        mut node,
        plugin,
        losses,
        ..
    } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    let event = timed(30, note(note_on(60, 0x8000)));
    assert_eq!(player.play(&[event]), [0.0; BLOCK]);
    assert_eq!(losses.blocks.get(), Losses::late(1));
    assert_eq!(losses.input.get(), Losses::ZERO);
    // The plugin never takes this block, and the event was in it.
    player.play(&[]);
    assert_eq!(losses.input.get(), Losses::refused(1));
    let lost = Losses::late(1) + Losses::refused(1);
    assert_eq!(losses.blocks.get(), lost);
    app.kill_server(plugin);
}

fn a_limit_without_end_waits_for_the_block(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    case.limit = Duration::MAX;
    let Made { mut node, .. } = app.make::<f32>(&case);
    assert_eq!(Player::new(&mut node).play(&[]), [-6.0; BLOCK]);
}

fn the_notes_of_a_server_that_ended_are_ended(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::EMIT);
    case.own_server = true;
    ends_its_notes(app, &case, App::kill_server);
}

fn the_notes_of_a_plugin_that_was_dropped_are_ended(app: &App, hosting: Hosting) {
    let case = case(hosting, word::EMIT);
    // A plugin of a server is kept by its node: dropping the handle ends nothing.
    if hosting.in_server {
        let Made {
            mut node, plugin, ..
        } = app.make::<f32>(&case);
        let mut player = Player::new(&mut node);
        player.play(&[]);
        player.play(&[]);
        let playing = player.notes_out();
        assert_ne!(playing, []);
        app.drop_plugin(plugin);
        player.play(&[]);
        assert_eq!(player.notes_out(), playing);
    } else {
        ends_its_notes(app, &case, App::drop_plugin);
    }
}

/// Takes a plugin away from under its node: drops one of this process, and ends the server of
/// one that has its own, whose node would keep it after a drop.
fn end_plugin(app: &App, hosting: Hosting, plugin: usize) {
    if hosting.in_server {
        app.kill_server(plugin);
        app.wait_for(plugin, |event| matches!(event, PluginEvent::Ended(_)));
    } else {
        app.drop_plugin(plugin);
    }
}

/// Plays a plugin that sounds notes, ends it with `end`, and reads that each note is ended once.
fn ends_its_notes(app: &App, case: &Case, end: impl FnOnce(&App, usize)) {
    let Made {
        mut node, plugin, ..
    } = app.make::<f32>(case);
    let mut player = Player::new(&mut node);
    let notes = |player: &mut Player<f32>| {
        player.play(&[]);
        player
            .notes_out()
            .into_iter()
            .map(|(_, _, what)| what)
            .collect::<Vec<_>>()
    };
    // Each block starts key 60, which it does not end.
    notes(&mut player);
    notes(&mut player);
    end(app, plugin);
    assert_eq!(notes(&mut player), [("off", 60); 2]);
    // Nobody measured these releases: MIDI 1.0's 64, `0x8000` in MIDI 2.0.
    assert_eq!(player.release_velocities(), [Velocity::DEFAULT_RELEASE; 2]);
    assert_eq!(notes(&mut player), []);
}

fn a_plugin_that_is_loaded_again_plays_on_in_its_node(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    case.own_server = hosting.in_server;
    let Made {
        mut node, plugin, ..
    } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    app.set(plugin, hosting.param(GAIN), 0.25);
    assert_eq!(player.play(&[]), [-9.0; BLOCK]);
    app.reload(plugin);
    assert_eq!(player.play(&[]), [-9.0; BLOCK]);
}

fn a_plugin_is_loaded_again_after_its_server_ended(app: &App, hosting: Hosting) {
    if !hosting.in_server {
        return;
    }
    let mut case = case(hosting, word::LEVEL);
    case.own_server = true;
    let Made {
        mut node, plugin, ..
    } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    app.set(plugin, hosting.param(GAIN), 0.25);
    app.save(plugin);
    // Written after the last save: the cell has it.
    app.set(plugin, hosting.param(GAIN), 0.75);
    assert_eq!(player.play(&[]), [-3.0; BLOCK]);
    app.kill_server(plugin);
    app.wait_for(plugin, |event| matches!(event, PluginEvent::Ended(_)));
    let ended = app.plugin_state(plugin);
    assert!(ended.starts_with("Ended("), "{ended}");
    assert_eq!(player.play(&[]), [0.0; BLOCK]);
    app.reload(plugin);
    assert_eq!(app.plugin_state(plugin), "Running");
    assert_eq!(player.play(&[]), [-3.0; BLOCK]);
}

/// What an export does.
fn a_second_instance_renders_offline_while_the_first_plays(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    case.own_server = hosting.in_server;
    let Made {
        mut node, plugin, ..
    } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    app.set(plugin, hosting.param(GAIN), 0.25);
    assert_eq!(player.play(&[]), [-9.0; BLOCK]);

    let clone = app.clone_offline(plugin, &case);
    let cell = app.find(clone, hosting.param(GAIN)).expect("a gain");
    assert_eq!(cell.load(), normalized(0.25));
    let (mut offline, _) = app
        .node::<f32>(clone, case.node_config())
        .expect("a node of the copy");
    let config = RenderConfig::default();
    let config = RenderConfig::new(
        config.sample_rate(),
        config.max_block(),
        RenderMode::Offline,
    );
    let mut export = Player::with_config(&mut offline, config);
    assert_eq!(export.play(&[]), [-9.0; BLOCK]);

    // Each has values of its own from here on, and the first plays on.
    app.set(clone, hosting.param(GAIN), 0.75);
    assert_eq!(export.play(&[]), [-3.0; BLOCK]);
    assert_eq!(player.play(&[]), [-9.0; BLOCK]);
    app.drop_plugin(clone);
    assert_eq!(player.play(&[]), [-9.0; BLOCK]);
}

fn a_server_that_ended_is_silence(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    case.own_server = true;
    let Made {
        mut node, plugin, ..
    } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    assert_eq!(player.play(&[]), [-6.0; BLOCK]);
    app.kill_server(plugin);
    assert_eq!(player.play(&[]), [0.0; BLOCK]);
    app.wait_for(plugin, |event| matches!(event, PluginEvent::Ended(_)));
    for _ in 0..3 {
        assert_eq!(player.play(&[]), [0.0; BLOCK]);
    }
}

/// `message` on the first channel of the second group.
fn in_group_2(message: ChannelVoice) -> Ump {
    let mut address = first_address();
    address.group = Group::new(1).expect("a group");
    midi2_ump(address, message)
}

fn messages_of_other_groups_are_counted(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::NOTES);
    let sysex = sysex7::Message::try_from(&[0xF0, 0x7D, 0xF7][..]).expect("a message");
    let packets = sysex.packets(Group::new(1).expect("a group"));
    let mut events = vec![timed(0, in_group_2(note_on(60, 0x8000)))];
    events.extend(packets.map(|packet| timed(0, packet)));
    for (groups, key, lost, messages) in [(1, 0.0, 2, 0), (2, 60.0, 0, 1)] {
        case.groups = GroupsSpanned::new(groups).expect("a count of groups");
        let Made {
            mut node,
            plugin,
            losses,
            ..
        } = app.make::<f32>(&case);
        let mut player = Player::new(&mut node);
        assert_eq!(player.play(&events), [key; BLOCK]);
        drop(player);
        assert_eq!(losses.unsupported.get().total(), lost);
        assert_eq!(app.finish(plugin).of(Kind::SysEx).count(), messages);
    }
}

fn a_note_off_without_room_is_sent_later(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::EMIT);
    // The room of a block of 512 frames, which eight blocks of 64 share: the plugin's events fill it early.
    case.out_events = 40;
    case.own_server = true;
    let Made {
        mut node, plugin, ..
    } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    let mut sounding = [0_usize; 128];
    let mut play = |blocks: usize| {
        for _ in 0..blocks {
            player.play(&[]);
            for (_, _, (what, key)) in player.notes_out() {
                let notes = &mut sounding[usize::from(key)];
                match what {
                    "on" => *notes += 1,
                    // The note-off of a note that itself found no room is for none.
                    "off" => *notes = notes.saturating_sub(1),
                    _ => {}
                }
            }
        }
        (sounding.iter().sum::<usize>(), player.rig.refused_events())
    };
    let (notes, refused) = play(16);
    assert!(
        notes > 0 && refused > 0,
        "{notes} notes, {refused} events refused"
    );
    end_plugin(app, hosting, plugin);
    assert_eq!(play(16).0, 0);
}

fn a_note_down_in_one_of_two_groups_is_down(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::HALVE);
    case.groups = GroupsSpanned::new(2).expect("a count of groups");
    let Made { mut node, .. } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    let on = note_on(60, 0x8000);
    player.play(&[
        timed(0, note(on)),
        timed(0, in_group_2(on)),
        timed(1, in_group_2(note_off(60))),
    ]);
    assert_eq!(player.rest(2 * TAIL / BLOCK), None);
    player.play(&[timed(0, note(note_off(60)))]);
    assert!(player.rest(2 * TAIL / BLOCK).is_some());
}

fn a_key_struck_twice_is_down_until_both_notes_end(app: &App, hosting: Hosting) {
    let case = case(hosting, word::HALVE);
    let Made { mut node, .. } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    let on = note(note_on(60, 0x8000));
    player.play(&[timed(0, on), timed(0, on), timed(1, note(note_off(60)))]);
    assert_eq!(player.rest(2 * TAIL / BLOCK), None);
    player.play(&[timed(0, note(note_off(60)))]);
    assert!(player.rest(2 * TAIL / BLOCK).is_some());
}

fn a_cut_system_exclusive_message_is_lost_input(app: &App, hosting: Hosting) {
    let Made {
        mut node,
        plugin,
        losses,
        ..
    } = app.make::<f32>(&case(hosting, word::HALVE));
    let mut player = Player::new(&mut node);
    let bytes: Vec<u8> = [0xF0].into_iter().chain(1..=20).chain([0xF7]).collect();
    let message = sysex7::Message::try_from(&bytes[..]).expect("a message");
    let first = message.packets(Group::MIN).next().expect("a packet");
    // A note of its Group ends a message in progress.
    player.play(&[timed(0, first), timed(1, note(note_on(60, 0x8000)))]);
    drop(player);
    assert_eq!(losses.input.get().total(), 1);
    assert_eq!(app.finish(plugin).of(Kind::SysEx).count(), 0);
}

fn a_restore_wakes_a_node_at_rest(app: &App, hosting: Hosting) {
    let (mut player, plugin) = at_rest(app, hosting, &case(hosting, word::HALVE));
    let state = app.save(plugin);
    let mut skipped = 0;
    for _ in 0..10 {
        player.play(&[]);
        let _ = player.rest(2 * TAIL / BLOCK);
        player.play(&[]);
        assert!(player.rig.is_skipped(), "it rests before");
        app.restore(plugin, state.clone());
        // A graph would run blocks all the time; this one comes a little later.
        std::thread::sleep(Duration::from_millis(5));
        player.play(&[]);
        skipped += usize::from(player.rig.is_skipped());
    }
    assert_eq!(skipped, 0, "of 10 restores, the node stayed asleep after");
}

fn what_is_asked_after_the_queue_closed_is_answered(app: &App, hosting: Hosting) {
    let plugin = app.load_then_drop_queue::<f32>(&case(hosting, word::LEVEL));
    std::thread::sleep(Duration::from_millis(100));
    let answer = app.save_within(plugin, Duration::from_secs(5));
    assert!(!answer.contains("Timeout"), "save: {answer}");
}

/// Nothing renders and nothing serves the queue: the state is asked of the plugin itself.
#[cfg(target_os = "linux")]
fn a_plugin_is_saved_with_no_queue_served(app: &App, hosting: Hosting) {
    let case = case(hosting, word::LEVEL);
    let (plugin, _queue, _graph) = app.load_unserved::<f32>(&case);
    assert_eq!(app.save_within(plugin, Duration::from_secs(5)), "a state");
}

fn an_ended_plugin_is_still_saved(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    case.own_server = true;
    let plugin = app.load::<f32>(&case);
    app.set(plugin, hosting.param(GAIN), 0.25);
    app.kill_server(plugin);
    app.wait_for(plugin, |event| matches!(event, PluginEvent::Ended(_)));
    let saved = app.save(plugin);
    assert!(!saved.has_current_state);
    let gain = saved
        .parameters
        .iter()
        .find(|p| p.id == hosting.param(GAIN));
    assert_eq!(gain.expect("a gain").value, normalized(0.25));
    // It loads with the value, over the older state.
    app.drop_plugin(plugin);
    case.saved = Some(saved);
    let loaded = app.load::<f32>(&case);
    let cell = app.find(loaded, hosting.param(GAIN)).expect("a gain");
    assert_eq!(cell.load(), normalized(0.25));
    assert!(app.save(loaded).has_current_state);
}

pub(crate) const MODE: u32 = 1;

/// A case whose blocks take one parameter value each: a value that is only queued for a block
/// arrives in a later one, so what the first block renders shows whether the plugin had it before.
fn one_value_a_block(hosting: Hosting) -> Case {
    let mut case = case(hosting, word::LEVEL);
    case.param_changes = Some(1);
    case.own_server = hosting.in_server;
    case
}

/// The plugin with a bypass parameter, `Mode`.
fn bypassable(app: &App, hosting: Hosting) -> usize {
    let mut case = case(hosting, word::LEVEL);
    case.script_value = EXTRA_FLAGS;
    app.load::<f32>(&case)
}

fn a_state_that_is_not_current_does_not_undo_the_bypass(app: &App, hosting: Hosting) {
    let plugin = bypassable(app, hosting);
    // Its parameters and its state say it plays, and what was saved beside them that it does not.
    let mut saved = app.save(plugin);
    saved.has_current_state = false;
    saved.is_bypassed = Some(true);
    app.restore(plugin, saved.clone());
    assert!(app.is_bypassed(plugin));
    assert_eq!(app.save(plugin).is_bypassed, Some(true));
    let opened = app.open(saved, hosting).expect("it loads");
    assert!(app.is_bypassed(opened));
}

fn the_later_of_two_ways_to_bypass_wins(app: &App, hosting: Hosting) {
    let plugin = bypassable(app, hosting);
    app.set(plugin, hosting.param(MODE), 0.0);
    app.set_bypass(plugin, true);
    assert_eq!(app.save(plugin).is_bypassed, Some(true));
    app.set_bypass(plugin, false);
    app.set(plugin, hosting.param(MODE), 1.0);
    assert_eq!(app.save(plugin).is_bypassed, Some(true));
    assert!(app.is_bypassed(plugin));
}

fn a_preset_replaces_what_was_written_before_it(app: &App, hosting: Hosting) {
    let plugin = app.load::<f32>(&case(hosting, word::LEVEL));
    app.set(plugin, hosting.param(GAIN), 0.75);
    let mut loading = app.load_preset(plugin);
    loading.wait_timeout(LIMIT).expect("it is loaded");
    let saved = app.save(plugin);
    let opened = app.open(saved, hosting).expect("it loads");
    let cell = app.find(opened, hosting.param(GAIN)).expect("a gain");
    assert_eq!(cell.load(), normalized(0.625));
    let (mut node, _) = app
        .node::<f32>(opened, case(hosting, word::LEVEL).node_config())
        .expect("a node");
    assert_eq!(Player::new(&mut node).play(&[]), [-4.5; BLOCK]);
}

/// A block takes one value and a save another, and then the plugin changes the second.
fn a_change_after_a_block_and_a_save_reaches_the_cell(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    case.own_server = true;
    let (plugin, queue, _graph) = app.load_unserved::<f32>(&case);
    let (mut node, _) = app.node::<f32>(plugin, case.node_config()).expect("a node");
    let mut player = Player::new(&mut node);
    app.set(plugin, hosting.param(MODE), 1.0);
    player.play(&[]);
    app.set(plugin, hosting.param(GAIN), 0.75);
    model::served(&queue, || app.save(plugin));
    let mut loading = app.load_preset(plugin);
    loading.wait_timeout(LIMIT).expect("it is loaded");
    let cell = app.find(plugin, hosting.param(GAIN)).expect("a gain");
    let end = Instant::now() + LIMIT;
    model::served(&queue, || {
        while cell.load() != normalized(0.625) {
            assert!(Instant::now() < end, "the cell says {:?}", cell.load());
            app.events(plugin);
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    queue.close();
}

/// The restore waits in an unserved queue: a block meanwhile takes the value written after it was
/// asked for, and the state then replaces it in the plugin.
fn a_write_taken_by_a_block_before_a_queued_restore_ran_wins(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    case.own_server = true;
    let (plugin, queue, _graph) = app.load_unserved::<f32>(&case);
    let (mut node, _) = app.node::<f32>(plugin, case.node_config()).expect("a node");
    let mut player = Player::new(&mut node);
    player.play(&[]);
    let saved = model::served(&queue, || app.save(plugin));
    let mut restoring = app.start_restore(plugin, saved);
    app.set(plugin, hosting.param(GAIN), 0.75);
    assert_eq!(player.play(&[]), [-3.0; BLOCK]);
    let newer = model::served(&queue, || {
        restoring.wait_timeout(LIMIT).expect("it is restored")
    });
    assert!(newer.contains(hosting.param(GAIN)), "{newer:?}");
    assert_eq!(player.play(&[]), [-3.0; BLOCK]);
    queue.close();
}

/// The server is stopped, so that the block with the value is still running on its thread when
/// the plugin is saved: nothing else has the value then.
#[cfg(target_os = "linux")]
fn a_value_of_a_block_that_is_running_is_saved_beside_the_state(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    case.own_server = true;
    case.limit = LIMIT;
    // With `Mode` for its bypass parameter.
    case.script_value = EXTRA_FLAGS;
    let Made {
        mut node, plugin, ..
    } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    player.play(&[]);
    app.signal_server(plugin, "-STOP");
    app.set(plugin, hosting.param(GAIN), 0.75);
    app.set_bypass(plugin, true);
    let mut saving = std::thread::scope(|scope| {
        scope.spawn(|| player.play(&[]));
        std::thread::sleep(Duration::from_millis(200));
        let saving = app.ask_save(plugin);
        app.signal_server(plugin, "-CONT");
        saving
    });
    let saved = saving.wait_timeout(LIMIT).expect("it is saved");
    let gain = saved
        .parameters
        .iter()
        .find(|p| p.id == hosting.param(GAIN));
    let gain = gain.expect("a gain");
    assert!(gain.is_unconfirmed, "{gain:?}");
    assert_eq!(gain.value, normalized(0.75));
    assert_eq!(saved.is_bypassed, Some(true));
}

/// The server is stopped, so that the restore does not end before the block with the note.
#[cfg(target_os = "linux")]
fn a_note_of_a_block_during_a_restore_is_played_after_it(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::NOTES);
    case.own_server = true;
    let Made {
        mut node, plugin, ..
    } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    player.play(&[]);
    let saved = app.save(plugin);
    app.signal_server(plugin, "-STOP");
    let mut restoring = app.start_restore(plugin, saved);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        player.play(&[timed(0, note(note_on(60, 0x8000)))]),
        [0.0; BLOCK]
    );
    app.signal_server(plugin, "-CONT");
    restoring.wait_timeout(LIMIT).expect("it is restored");
    assert_eq!(player.play(&[]), [60.0; BLOCK]);
}

/// VST 3's controller takes its half of a state after the component has taken its own: one that
/// refuses leaves the component with the saved values and the app with its own.
fn a_restore_that_fails_halfway_leaves_the_apps_values(app: &App, hosting: Hosting) {
    if hosting.format != Format::Vst3 {
        return;
    }
    let made = app.make::<f32>(&case(hosting, word::LEVEL));
    let (mut node, plugin) = (made.node, made.plugin);
    let mut player = Player::new(&mut node);
    app.set(plugin, hosting.param(GAIN), 0.25);
    player.play(&[]);
    let mut saved = app.save(plugin);
    let state = saved.state.take().expect("a state");
    let mut values = app::transcript_of(&state).values;
    values[SCRIPT as usize] = REFUSE_CONTROLLER_LOAD;
    let mut refused = app::with_script(&state, word::LEVEL, values);
    refused.controller.clone_from(&state.controller);
    saved.state = Some(refused);
    app.set(plugin, hosting.param(GAIN), 0.75);
    assert_eq!(player.play(&[]), [-3.0; BLOCK]);
    app.restore_error(plugin, saved);
    assert_eq!(player.play(&[]), [-3.0; BLOCK]);
}

fn a_restore_replaces_a_value_of_a_refused_block(app: &App, hosting: Hosting) {
    let made = app.make::<f32>(&case(hosting, word::LEVEL));
    let (mut node, plugin) = (made.node, made.plugin);
    let mut player = Player::new(&mut node);
    app.set(plugin, hosting.param(GAIN), 0.25);
    player.play(&[]);
    let saved = app.save(plugin);
    let state = saved.state.as_ref().expect("a state");
    let values = app::transcript_of(state).values;
    let mut refusing = saved.clone();
    let word = word::LEVEL | word::REFUSE_PROCESS;
    refusing.state = Some(app::with_script(state, word, values));
    app.restore(plugin, refusing);
    app.set(plugin, hosting.param(GAIN), 0.75);
    assert_eq!(player.play(&[]), [0.0; BLOCK]);
    app.restore(plugin, saved);
    assert_eq!(player.play(&[]), [-9.0; BLOCK]);
    let cell = app.find(plugin, hosting.param(GAIN)).expect("a gain");
    assert_eq!(cell.load(), normalized(0.25));
}

/// A block takes one value here: a plugin in a server is given the others without one, before its
/// first. One in your process is not: it takes a flush on another thread than its own alone.
fn more_values_than_a_block_takes_are_there_before_the_first(app: &App, hosting: Hosting) {
    // An Audio Unit takes values with a block alone.
    if hosting.format == Format::Au || !hosting.in_server {
        return;
    }
    let plugin = app.load::<f32>(&case(hosting, word::LEVEL));
    let mut saved = app.save(plugin);
    app.drop_plugin(plugin);
    saved.has_current_state = false;
    let changed = [(hosting.param(GAIN), 0.25), (hosting.param(MODE), 0.5)];
    for (id, value) in changed {
        let parameter = saved.parameters.iter_mut().find(|p| p.id == id);
        parameter.expect("a parameter").value = normalized(value);
    }
    for is_restored in [false, true] {
        let mut case = one_value_a_block(hosting);
        if !is_restored {
            case.saved = Some(saved.clone());
        }
        let Made {
            mut node, plugin, ..
        } = app.make::<f32>(&case);
        if is_restored {
            app.restore(plugin, saved.clone());
        }
        // The work may still be giving the values, and a block beside that does not reach the
        // plugin.
        let mut player = Player::new(&mut node);
        let deadline = Instant::now() + LIMIT;
        let mut heard = player.play(&[]);
        while heard == [0.0; BLOCK] {
            assert!(Instant::now() < deadline, "it never plays");
            std::thread::sleep(Duration::from_millis(2));
            heard = player.play(&[]);
        }
        assert_eq!(heard, [-9.0; BLOCK]);
        // One block reached the plugin, so what it did not take came without one.
        let records = app.finish(plugin).records;
        for id in [GAIN, MODE] {
            assert!(
                records
                    .iter()
                    .any(|r| r.kind == Kind::ParamIn && r.id == id),
                "{id}, restored {is_restored}"
            );
        }
    }
}

/// The test plugin's activation waits at its gate, so that the new instance is not yet there:
/// the plugin has been saved for it by then, and the old one plays on and takes what is written.
fn a_write_made_while_a_plugin_is_loaded_again_is_kept(app: &App, hosting: Hosting) {
    // An Audio Unit has no file to put a gate beside.
    if hosting.format == Format::Au {
        return;
    }
    let folder = tempfile::tempdir().expect("a folder");
    let file = app.install_apart(hosting.format, folder.path());
    let mut case = case(hosting, word::LEVEL);
    case.file = Some(file.clone());
    case.own_server = true;
    // With `Mode` for its bypass parameter.
    case.script_value = EXTRA_FLAGS;
    // A queue of its own: the gate holds the thread that serves it.
    let (plugin, queue, _graph) = app.load_unserved::<f32>(&case);
    let (mut node, _) = app.node::<f32>(plugin, case.node_config()).expect("a node");
    let mut player = Player::new(&mut node);
    player.play(&[]);
    let gain = app.find(plugin, hosting.param(GAIN)).expect("a gain");
    let bypass = app.find(plugin, hosting.param(MODE)).expect("a bypass");
    let beside = |suffix: &str| {
        let mut path = file.clone().into_os_string();
        path.push(suffix);
        PathBuf::from(path)
    };
    let (gate, waiting) = (beside(".activate-gate"), beside(".activate-waiting"));
    std::fs::write(&gate, []).expect("a gate");
    std::thread::scope(|scope| {
        scope.spawn(|| model::served(&queue, || app.reload(plugin)));
        let end = Instant::now() + LIMIT;
        while !waiting.exists() {
            assert!(Instant::now() < end, "it is not activated");
            std::thread::sleep(Duration::from_millis(2));
        }
        // The main thread may be in the gate: the cells and the node do without it.
        gain.store(normalized(0.75));
        bypass.store(normalized(1.0));
        assert_eq!(player.play(&[]), [-3.0; BLOCK]);
        std::fs::remove_file(&gate).expect("the gate opens");
    });
    assert_eq!(gain.load(), normalized(0.75));
    assert_eq!(player.play(&[]), [-3.0; BLOCK]);
    assert_eq!(gain.load(), normalized(0.75));
    assert!(app.is_bypassed(plugin));
    queue.close();
}

/// The restore is asked for while the new instance of a reload is being made: it is what the
/// plugin has in the end, not the state the reload took.
fn a_restore_asked_while_a_plugin_is_loaded_again_is_kept(app: &App, hosting: Hosting) {
    // An Audio Unit has no file to put a gate beside.
    if hosting.format == Format::Au {
        return;
    }
    let folder = tempfile::tempdir().expect("a folder");
    let file = app.install_apart(hosting.format, folder.path());
    let mut case = case(hosting, word::LEVEL);
    case.file = Some(file.clone());
    case.own_server = true;
    let (plugin, queue, _graph) = app.load_unserved::<f32>(&case);
    let (mut node, _) = app.node::<f32>(plugin, case.node_config()).expect("a node");
    let mut player = Player::new(&mut node);
    app.set(plugin, hosting.param(GAIN), 0.25);
    player.play(&[]);
    let saved = model::served(&queue, || app.save(plugin));
    app.set(plugin, hosting.param(GAIN), 0.5);
    player.play(&[]);
    let beside = |suffix: &str| {
        let mut path = file.clone().into_os_string();
        path.push(suffix);
        PathBuf::from(path)
    };
    let (gate, waiting) = (beside(".activate-gate"), beside(".activate-waiting"));
    // In this process the reload is made on the main thread, which the gate would hold; the
    // restore is asked for in the same call, before it can be.
    let is_gated = hosting.in_server;
    if is_gated {
        std::fs::write(&gate, []).expect("a gate");
    }
    std::thread::scope(|scope| {
        let done = scope.spawn(|| {
            let at_once = (!is_gated).then(|| saved.clone());
            let (mut reloading, mut restoring) = app.start_reload(plugin, at_once);
            if is_gated {
                let end = Instant::now() + LIMIT;
                while !waiting.exists() {
                    assert!(Instant::now() < end, "it is not activated");
                    std::thread::sleep(Duration::from_millis(2));
                }
                restoring = Some(app.start_restore(plugin, saved.clone()));
                std::fs::remove_file(&gate).expect("the gate opens");
            }
            let mut restoring = restoring.expect("asked for");
            if is_gated {
                reloading.wait_timeout(LIMIT).expect("it is loaded again");
                restoring.wait_timeout(LIMIT).expect("it is restored");
            } else {
                app.on_main(move |_| {
                    au::answer(&mut reloading);
                    au::answer(&mut restoring);
                });
            }
        });
        while !done.is_finished() {
            queue.run_for(Duration::from_millis(1), |failure| {
                panic!("{}", failure.error())
            });
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    let gain = app.find(plugin, hosting.param(GAIN)).expect("a gain");
    assert_eq!(player.play(&[]), [-9.0; BLOCK]);
    assert_eq!(gain.load(), normalized(0.25));
    queue.close();
}

/// Both restores wait in an unserved queue: the later one replaces what was set before it, and
/// neither what was set after.
fn a_write_after_two_queued_restores_wins(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    case.own_server = true;
    let (plugin, queue, _graph) = app.load_unserved::<f32>(&case);
    let (mut node, _) = app.node::<f32>(plugin, case.node_config()).expect("a node");
    let mut player = Player::new(&mut node);
    let [first, second] = [0.25, 0.5].map(|value| {
        app.set(plugin, hosting.param(GAIN), value);
        player.play(&[]);
        model::served(&queue, || app.save(plugin))
    });
    let mut restoring = app.start_restore(plugin, first);
    let mut restoring_again = app.start_restore(plugin, second);
    let gain = app.find(plugin, hosting.param(GAIN)).expect("a gain");
    gain.store(normalized(0.75));
    player.play(&[]);
    player.play(&[]);
    model::served(&queue, || {
        restoring.wait_timeout(LIMIT).expect("it is restored");
        restoring_again
            .wait_timeout(LIMIT)
            .expect("it is restored again");
    });
    assert_eq!(gain.load(), normalized(0.75));
    assert_eq!(player.play(&[]), [-3.0; BLOCK]);
    queue.close();
}

/// The earlier restore is of a save that has its values over its state: they are replaced by the
/// later restore, as its state is.
fn the_values_of_a_replaced_restore_do_not_win(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    case.own_server = true;
    let (plugin, queue, _graph) = app.load_unserved::<f32>(&case);
    let (mut node, _) = app.node::<f32>(plugin, case.node_config()).expect("a node");
    let mut player = Player::new(&mut node);
    let [mut first, second] = [0.25, 0.5].map(|value| {
        app.set(plugin, hosting.param(GAIN), value);
        player.play(&[]);
        model::served(&queue, || app.save(plugin))
    });
    // As what was saved of a plugin that had ended.
    first.has_current_state = false;
    let mut restoring = app.start_restore(plugin, first);
    let mut restoring_again = app.start_restore(plugin, second);
    model::served(&queue, || {
        restoring.wait_timeout(LIMIT).expect("it is restored");
        restoring_again
            .wait_timeout(LIMIT)
            .expect("it is restored again");
    });
    let gain = app.find(plugin, hosting.param(GAIN)).expect("a gain");
    assert_eq!(player.play(&[]), [-6.0; BLOCK]);
    assert_eq!(gain.load(), normalized(0.5));
    queue.close();
}

/// No port config has the id, so the restore fails before the plugin takes anything.
fn a_restore_that_fails_on_the_ports_keeps_what_was_written(app: &App, hosting: Hosting) {
    let made = app.make::<f32>(&case(hosting, word::LEVEL));
    let (mut node, plugin) = (made.node, made.plugin);
    let mut player = Player::new(&mut node);
    player.play(&[]);
    let mut saved = app.save(plugin);
    saved.settings = saved
        .settings
        .clone()
        .with_port_config(PortConfigId::new(987_654));
    app.set(plugin, hosting.param(GAIN), 0.75);
    app.restore_error(plugin, saved);
    let cell = app.find(plugin, hosting.param(GAIN)).expect("a gain");
    let end = Instant::now() + LIMIT;
    while player.play(&[]) != [-3.0; BLOCK] {
        assert!(Instant::now() < end, "the value never came");
        std::thread::sleep(Duration::from_millis(2));
    }
    app.events(plugin);
    assert_eq!(cell.load(), normalized(0.75));
}

/// The queue is closed with the restore in it, so that it is never made: the node plays on.
fn a_restore_never_made_keeps_what_was_written(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    case.own_server = true;
    let (plugin, queue, _graph) = app.load_unserved::<f32>(&case);
    let (mut node, _) = app.node::<f32>(plugin, case.node_config()).expect("a node");
    let mut player = Player::new(&mut node);
    player.play(&[]);
    let saved = model::served(&queue, || app.save(plugin));
    app.set(plugin, hosting.param(GAIN), 0.75);
    let mut restoring = app.start_restore(plugin, saved);
    queue.close();
    assert!(restoring.wait_timeout(LIMIT).is_err(), "it is not restored");
    assert_eq!(player.play(&[]), [-3.0; BLOCK]);
}

/// The values are asked for after two restores are, and before the work takes them: the answer is
/// in when the second gives the plugin its state, and from before it.
#[cfg(target_os = "linux")]
fn an_answer_asked_for_before_a_restore_does_not_undo_it(app: &App, hosting: Hosting) {
    // Only the test plugin's CLAP half changes its values when it loads a preset.
    if hosting.format != Format::Clap {
        return;
    }
    let mut case = case(hosting, word::LEVEL);
    case.own_server = true;
    let (plugin, queue, _graph) = app.load_unserved::<f32>(&case);
    app.set(plugin, hosting.param(GAIN), 0.25);
    let saved = model::served(&queue, || app.save(plugin));
    let mut loading = app.load_preset(plugin);
    loading.wait_timeout(LIMIT).expect("it is loaded");
    // The work has a value to flush when it takes the notice, and only then asks for the values:
    // the stopped server holds it in the flush while two restores are asked for. The first
    // leaves the state alone, and waits for another flush; the server goes on there, so that the
    // answer is in before the second gives the plugin its state.
    app.set(plugin, hosting.param(MODE), 1.0);
    app.signal_server(plugin, "-STOP");
    let mut without_state = saved.clone();
    without_state.state = None;
    without_state.has_current_state = false;
    let mode = hosting.param(MODE);
    without_state.parameters.retain(|p| p.id == mode);
    // By hand, so that nothing is done after the second restore but what the test says.
    let serve = || {
        queue.run_for(Duration::from_millis(1), |failure| {
            panic!("{}", failure.error())
        });
        std::thread::sleep(Duration::from_millis(1));
    };
    let mut restoring = std::thread::scope(|scope| {
        let server = scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(100));
            let _replaced = app.start_restore(plugin, without_state);
            let restoring = app.start_restore(plugin, saved);
            std::thread::sleep(Duration::from_millis(650));
            app.signal_server(plugin, "-CONT");
            restoring
        });
        while !server.is_finished() {
            serve();
        }
        server.join().expect("it was asked")
    });
    let end = Instant::now() + LIMIT;
    while restoring.wait_timeout(Duration::ZERO).is_err() {
        assert!(Instant::now() < end, "it is not restored");
        serve();
    }
    // The values the work asks for from here on are not answered: what the cell says is what the
    // restore and the answers that came with it left.
    app.signal_server(plugin, "-STOP");
    for _ in 0..20 {
        serve();
    }
    let cell = app.find(plugin, hosting.param(GAIN)).expect("a gain");
    assert_eq!(cell.load(), normalized(0.25));
    app.signal_server(plugin, "-CONT");
    for _ in 0..50 {
        serve();
    }
    assert_eq!(cell.load(), normalized(0.25));
    // The app was to be told of the values the preset changed.
    let events = app.events(plugin);
    let is_told = events
        .iter()
        .any(|event| matches!(event, PluginEvent::ValuesRead { .. }));
    assert!(is_told, "{events:?}");
    queue.close();
}

/// The value is in its cell until a block takes it, and the plugin does not say it yet.
fn a_bypass_of_a_node_not_yet_rendered_is_told(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    case.script_value = EXTRA_FLAGS;
    let made = app.make::<f32>(&case);
    app.set_bypass(made.plugin, true);
    assert!(app.is_bypassed(made.plugin));
}

/// The plugin's window edits `Gain`, and the app writes it before it takes what the plugin said.
fn an_edit_not_yet_taken_does_not_undo_a_later_write(app: &App, hosting: Hosting) {
    // A VST 3 edit is made on the main thread, and a CLAP one comes out of a block.
    if hosting.format != Format::Clap {
        return;
    }
    let mut case = case(hosting, word::LEVEL);
    case.own_server = true;
    let (plugin, queue, _graph) = app.load_unserved::<f32>(&case);
    let (mut node, _) = app.node::<f32>(plugin, case.node_config()).expect("a node");
    let mut player = Player::new(&mut node);
    app.set(plugin, hosting.param(SCRIPT), EDIT_GESTURE);
    player.play(&[]);
    app.set(plugin, hosting.param(GAIN), 0.75);
    player.play(&[]);
    let cell = app.find(plugin, hosting.param(GAIN)).expect("a gain");
    for _ in 0..20 {
        model::served(&queue, || std::thread::sleep(Duration::from_millis(5)));
        app.events(plugin);
    }
    assert_eq!(cell.load(), normalized(0.75));
    queue.close();
}

/// The test plugin refuses every state loaded while its script says so: the write made just
/// before, which no block has, is not lost with the restore.
fn a_restore_the_plugin_refuses_keeps_what_was_written(app: &App, hosting: Hosting) {
    // Only the test plugin's CLAP half is told by its script to refuse one.
    if hosting.format != Format::Clap {
        return;
    }
    let made = app.make::<f32>(&case(hosting, word::LEVEL));
    let (mut node, plugin) = (made.node, made.plugin);
    let mut player = Player::new(&mut node);
    let saved = app.save(plugin);
    app.set(plugin, hosting.param(SCRIPT), REFUSE_LOAD);
    player.play(&[]);
    app.set(plugin, hosting.param(GAIN), 0.75);
    app.restore_error(plugin, saved);
    let end = Instant::now() + LIMIT;
    while player.play(&[]) != [-3.0; BLOCK] {
        assert!(Instant::now() < end, "the value never came");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// As a channel does: no event yet is a time out, and a closed plugin has no more.
fn waiting_for_an_event_says_whether_more_can_come(app: &App, hosting: Hosting) {
    let (plugin, queue, _graph) = app.load_unserved::<f32>(&case(hosting, word::LEVEL));
    app.events(plugin);
    let short = Duration::from_millis(10);
    let waited = app.wait_next_event(plugin, short);
    assert!(
        matches!(waited, Err(RecvTimeoutError::Timeout)),
        "{waited:?}"
    );
    queue.close();
    let waited = app.wait_next_event(plugin, short);
    assert!(
        matches!(waited, Err(RecvTimeoutError::Disconnected)),
        "{waited:?}"
    );
}

/// What was saved of a plugin with a state of a `Gain` of -9 dB, and a value of -3 dB that is newer
/// than it. `Gain` is the last of its parameters, after others that are given too.
fn saved_with_a_newer_gain(app: &App, hosting: Hosting) -> tutti_nodes_plugin::SavedPlugin {
    let plugin = app.load::<f32>(&case(hosting, word::LEVEL));
    app.set(plugin, hosting.param(GAIN), 0.25);
    let mut saved = app.save(plugin);
    saved.has_current_state = false;
    let gain = hosting.param(GAIN);
    let at = saved.parameters.iter().position(|p| p.id == gain);
    let mut parameter = saved.parameters.remove(at.expect("a gain"));
    parameter.value = normalized(0.75);
    saved.parameters.push(parameter);
    app.drop_plugin(plugin);
    saved
}

/// Writes `Gain` and another parameter and plays a block, which takes `Gain` alone: the other one
/// is the first to be given from then on.
fn write_two_values(app: &App, hosting: Hosting, plugin: usize, player: &mut Player<f32>) {
    app.set(plugin, hosting.param(GAIN), 0.25);
    app.set(plugin, hosting.param(MODE), 1.0);
    player.play(&[]);
}

fn a_loaded_plugin_has_the_saved_values_in_its_first_block(app: &App, hosting: Hosting) {
    let mut case = one_value_a_block(hosting);
    case.saved = Some(saved_with_a_newer_gain(app, hosting));
    let Made { mut node, .. } = app.make::<f32>(&case);
    assert_eq!(Player::new(&mut node).play(&[]), [-3.0; BLOCK]);
}

fn a_restored_plugin_has_the_saved_values_in_its_first_block(app: &App, hosting: Hosting) {
    let saved = saved_with_a_newer_gain(app, hosting);
    let Made {
        mut node, plugin, ..
    } = app.make::<f32>(&one_value_a_block(hosting));
    let mut player = Player::new(&mut node);
    write_two_values(app, hosting, plugin, &mut player);
    app.restore(plugin, saved);
    assert_eq!(player.play(&[]), [-3.0; BLOCK]);
}

fn a_plugin_loaded_again_has_its_values_in_its_first_block(app: &App, hosting: Hosting) {
    let Made {
        mut node, plugin, ..
    } = app.make::<f32>(&one_value_a_block(hosting));
    let mut player = Player::new(&mut node);
    app.set(plugin, hosting.param(GAIN), 0.25);
    player.play(&[]);
    // The state it is loaded with again has -9 dB.
    app.save(plugin);
    app.set(plugin, hosting.param(GAIN), 0.75);
    app.set(plugin, hosting.param(MODE), 1.0);
    // Not the block after the write for certain: the background work may have the value's lock.
    let deadline = Instant::now() + Duration::from_secs(10);
    while player.play(&[]) != [-3.0; BLOCK] {
        assert!(Instant::now() < deadline, "the value never came");
    }
    if hosting.in_server {
        app.kill_server(plugin);
        app.wait_for(plugin, |event| matches!(event, PluginEvent::Ended(_)));
    }
    app.reload(plugin);
    assert_eq!(player.play(&[]), [-3.0; BLOCK]);
}

/// A test plugin flags `Mode` as its bypass when its script says so. A saved value that says
/// nothing of the bypass leaves it as it is.
fn a_bypass_is_saved_and_brought_back(app: &App, hosting: Hosting) {
    let mut bypassable = case(hosting, word::LEVEL);
    bypassable.script_value = EXTRA_FLAGS;
    bypassable.own_server = hosting.in_server;
    let plugin = app.load::<f32>(&bypassable);
    let playing = app.save(plugin);
    assert_eq!(playing.is_bypassed, Some(false));

    app.set_bypass(plugin, true);
    let bypassed = app.save(plugin);
    assert_eq!(bypassed.is_bypassed, Some(true));

    let state = bypassed.state.clone().expect("a state");
    let of_nothing = tutti_nodes_plugin::SavedPlugin::new(bypassed.id.clone()).with_state(state);
    assert_eq!(of_nothing.is_bypassed, None);
    app.restore(plugin, of_nothing);
    assert!(app.is_bypassed(plugin));

    app.restore(plugin, playing.clone());
    assert!(!app.is_bypassed(plugin));
    app.restore(plugin, bypassed.clone());
    assert!(app.is_bypassed(plugin));

    app.reload(plugin);
    assert!(app.is_bypassed(plugin));

    app.reload(plugin);
    assert!(app.is_bypassed(plugin));

    let opened = app.open(bypassed.clone(), hosting).expect("it loads");
    assert!(app.is_bypassed(opened));

    // With a state from before it was bypassed, which does not have the bypass.
    let mut apart = playing;
    apart.is_bypassed = Some(true);
    app.restore(plugin, apart.clone());
    assert!(app.is_bypassed(plugin));
    let opened = app.open(apart, hosting).expect("it loads");
    assert!(app.is_bypassed(opened));
}

fn a_moved_plugin_is_loaded_from_its_new_path(app: &App, hosting: Hosting) {
    // An Audio Unit has no file.
    if hosting.format == Format::Au {
        return;
    }
    let folder = tempfile::tempdir().expect("a folder");
    let old = app.install_apart(hosting.format, folder.path());
    let mut there = case(hosting, word::LEVEL);
    there.file = Some(old.clone());
    let plugin = app.load::<f32>(&there);
    app.set(plugin, hosting.param(GAIN), 0.25);
    let saved = app.save(plugin);
    assert_eq!(saved.path.as_deref(), Some(old.as_path()));
    app.drop_plugin(plugin);

    let moved = folder.path().join("moved");
    std::fs::create_dir(&moved).expect("a folder");
    let new = moved.join(old.file_name().expect("a name"));
    std::fs::rename(&old, &new).expect("the file is moved");
    assert!(app.open(saved.clone(), hosting).is_err());

    let opened = app.open(saved.with_path(&new), hosting).expect("it loads");
    let again = app.save(opened);
    assert_eq!(again.path, Some(new));
    let gain = again
        .parameters
        .iter()
        .find(|parameter| parameter.id == hosting.param(GAIN));
    assert_eq!(gain.expect("a gain").value, normalized(0.25));
}

/// Its thread is read in `/proc`.
#[cfg(target_os = "linux")]
fn the_work_rests_once_the_server_ended(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    case.own_server = true;
    let (plugin, queue, _graph) = app.load_unserved::<f32>(&case);
    let (mut node, _) = app.node::<f32>(plugin, case.node_config()).expect("a node");
    let mut player = Player::new(&mut node);
    app.set(plugin, hosting.param(GAIN), 0.25);
    assert_eq!(player.play(&[]), [-9.0; BLOCK]);
    app.kill_server(plugin);
    // The server's end is there before the work first looks.
    std::thread::sleep(Duration::from_millis(500));
    let (tid, tids) = std::sync::mpsc::channel();
    let served = queue.clone();
    let thread = std::thread::spawn(move || {
        let me = std::fs::read_link("/proc/thread-self").expect("linux");
        tid.send(me).expect("sent");
        served.run(|failure| panic!("{}", failure.error()));
    });
    let me = tids.recv().expect("its id");
    let ticks = || -> u64 {
        let stat = std::fs::read_to_string(std::path::Path::new("/proc").join(&me).join("stat"))
            .expect("stat");
        let rest = stat.rsplit(')').next().expect("fields");
        let fields: Vec<_> = rest.split_whitespace().collect();
        fields[11].parse::<u64>().expect("utime") + fields[12].parse::<u64>().expect("stime")
    };
    std::thread::sleep(Duration::from_millis(500));
    let before = ticks();
    std::thread::sleep(Duration::from_secs(2));
    let used = ticks() - before;
    eprintln!("work thread used {used} ticks in 2 s");
    queue.close();
    thread.join().expect("it ends");
    app.drop_plugin(plugin);
    assert!(
        used < 20,
        "the work used {used} ticks of 200 in 2 s with nothing to do"
    );
}

/// Blocks as far apart as those of a buffer of 1024 or 2048 frames, each with a value written.
fn loses_no_block(app: &App, hosting: Hosting, mode: ProcessMode, render: RenderMode) {
    let mut case = case(hosting, word::LEVEL);
    case.own_server = true;
    case.mode = mode;
    let Made {
        mut node,
        plugin,
        losses,
        ..
    } = app.make::<f32>(&case);
    let config = RenderConfig::default();
    let config = RenderConfig::new(config.sample_rate(), config.max_block(), render);
    let mut player = Player::with_config(&mut node, config);
    for i in 0..BLOCKS_APART {
        app.set(
            plugin,
            hosting.param(GAIN),
            if i.is_multiple_of(2) { 0.25 } else { 0.75 },
        );
        assert_ne!(player.play(&[]), [0.0; BLOCK], "block {i}");
        std::thread::sleep(Duration::from_micros(19_000 + (i % 40) * 100));
    }
    assert_eq!(losses.blocks.get().total(), 0);
}

fn no_block_is_lost_to_the_work(app: &App, hosting: Hosting) {
    loses_no_block(app, hosting, ProcessMode::Realtime, RenderMode::Realtime);
}

fn an_offline_render_loses_no_block_to_the_work(app: &App, hosting: Hosting) {
    loses_no_block(app, hosting, ProcessMode::Offline, RenderMode::Offline);
}

/// A note on in one block and off in the next, with a parameter written in each, as automation does.
fn no_note_hangs_while_values_are_written(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::NOTES);
    case.own_server = true;
    let Made {
        mut node,
        plugin,
        losses,
        ..
    } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    let pause = |i: u64| std::thread::sleep(Duration::from_micros(19_500 + (i % 20) * 100));
    let write = |i: u64| {
        app.set(
            plugin,
            hosting.param(1),
            if i.is_multiple_of(2) { 0.25 } else { 0.75 },
        )
    };
    for i in 0..NOTES_PLAYED {
        write(i);
        player.play(&[timed(0, note(note_on(60, 0x8000)))]);
        pause(i);
        write(i + 1);
        player.play(&[timed(0, note(note_off(60)))]);
        pause(i);
        let after = player.play(&[]);
        pause(i);
        let still = player.play(&[]);
        assert!(
            still == [0.0; BLOCK],
            "note {i}: key {} still down after its Note Off ({} before), losses {:?}",
            still[0],
            after[0],
            losses.blocks.get()
        );
    }
}

/// The note on comes while the plugin is out of reach, and waits for it.
fn the_events_of_a_restart_are_played_after_it(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::NOTES);
    case.own_server = true;
    let Made {
        mut node, plugin, ..
    } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    player.play(&[timed(0, note(note_on(40, 0x8000)))]);
    assert_eq!(player.play(&[]), [40.0; BLOCK]);
    app.script(plugin, word::NOTES, ASK_RESTART);
    // Silence: the restart has the plugin, or has just given it back without its notes.
    while player.play(&[]) == [40.0; BLOCK] {}
    player.play(&[timed(0, note(note_on(60, 0x8000)))]);
    // A call made now waits for the plugin, and is answered.
    let text = app.value_to_text(plugin, hosting.param(GAIN));
    assert!(text.is_ok(), "{text:?}");
    app.wait_for(plugin, |event| matches!(event, PluginEvent::Restarted));
    player.play(&[]);
    assert_eq!(player.play(&[]), [60.0; BLOCK]);
    player.play(&[timed(0, note(note_off(60)))]);
    assert_eq!(player.play(&[]), [0.0; BLOCK]);
}

fn a_reload_ends_the_held_notes(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::NOTES);
    case.own_server = hosting.in_server;
    let Made {
        mut node, plugin, ..
    } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    player.play(&[timed(0, note(note_on(40, 0x8000)))]);
    assert_eq!(player.play(&[]), [40.0; BLOCK]);
    app.reload(plugin);
    assert_eq!(player.play(&[]), [0.0; BLOCK]);
    // Its note off finds nothing, and the next note plays and ends.
    player.play(&[timed(0, note(note_off(40)))]);
    player.play(&[timed(0, note(note_on(60, 0x8000)))]);
    assert_eq!(player.play(&[]), [60.0; BLOCK]);
    player.play(&[timed(0, note(note_off(60)))]);
    assert_eq!(player.play(&[]), [0.0; BLOCK]);
}

/// The work waits for a state of a plugin that hangs, and your thread waits for nothing.
#[cfg(target_os = "linux")]
fn a_plugin_that_does_not_answer_holds_up_no_call(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    case.own_server = true;
    let plugin = app.make::<f32>(&case).plugin;
    let process = app.server_process(plugin);
    app.signal_server(plugin, "-STOP");
    app.start_save(plugin);
    std::thread::sleep(Duration::from_millis(200));
    // A call that waits would do so for good: then the server is ended, so that the case fails.
    let (done, is_done) = std::sync::mpsc::channel::<()>();
    let watch = std::thread::spawn(move || {
        if is_done.recv_timeout(Duration::from_secs(10)).is_err() {
            send_signal(&process, "-KILL");
        }
    });
    let started = Instant::now();
    app.check_writable(plugin);
    app.call_without_waiting(plugin);
    app.drop_plugin(plugin);
    let waited = started.elapsed();
    done.send(()).expect("the watch waits");
    watch.join().expect("the watch ends");
    assert!(waited < Duration::from_secs(5), "{waited:?}");
    // The work still waits for the state: the server's end answers it, so that the queue closes.
    app.kill_server(plugin);
}

/// While a node has the plugin, its work gives it nothing by itself, however long no block runs:
/// it would have the plugin when the next one comes.
fn a_write_waits_for_the_next_block_of_a_node(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    case.own_server = true;
    let Made {
        mut node, plugin, ..
    } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    player.play(&[]);
    app.set(plugin, hosting.param(GAIN), 0.25);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(player.play(&[]), [-9.0; BLOCK]);
    let saved = app.finish(plugin);
    // A flush, which a VST 3 plugin sees as a block of no frames.
    assert_eq!(saved.of(Kind::Flush).count(), 0);
    assert!(saved.of(Kind::Block).all(|block| block.id != 0));
}

/// Runs a restart of a plugin whose server is stopped, so that the node cannot reach it, and gives
/// `during` the node meanwhile.
#[cfg(target_os = "linux")]
fn during_a_restart(app: &App, plugin: usize, during: impl FnOnce()) {
    app.signal_server(plugin, "-STOP");
    app.start_restart(plugin);
    std::thread::sleep(Duration::from_millis(200));
    during();
    app.signal_server(plugin, "-CONT");
    app.wait_for(plugin, |event| matches!(event, PluginEvent::Restarted));
}

#[cfg(target_os = "linux")]
fn restart_blocks_are_counted(app: &App, hosting: Hosting, mode: ProcessMode, render: RenderMode) {
    let mut case = case(hosting, word::LEVEL);
    case.own_server = true;
    case.mode = mode;
    let Made {
        mut node,
        plugin,
        losses,
        ..
    } = app.make::<f32>(&case);
    let config = RenderConfig::default();
    let config = RenderConfig::new(config.sample_rate(), config.max_block(), render);
    let mut player = Player::with_config(&mut node, config);
    assert_eq!(player.play(&[]), [-6.0; BLOCK]);
    during_a_restart(app, plugin, || {
        for _ in 0..10 {
            assert_eq!(player.play(&[]), [0.0; BLOCK]);
        }
    });
    assert_eq!(losses.blocks.get().total(), 10);
}

#[cfg(target_os = "linux")]
fn the_silent_blocks_of_a_restart_are_counted(app: &App, hosting: Hosting) {
    restart_blocks_are_counted(app, hosting, ProcessMode::Realtime, RenderMode::Realtime);
}

#[cfg(target_os = "linux")]
fn an_export_counts_the_silent_blocks_of_a_restart(app: &App, hosting: Hosting) {
    restart_blocks_are_counted(app, hosting, ProcessMode::Offline, RenderMode::Offline);
}

/// A node made while the work flushes a plugin that had none.
#[cfg(target_os = "linux")]
fn a_silent_block_while_values_are_given_is_counted(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    case.own_server = true;
    let plugin = app.load::<f32>(&case);
    let (mut node, _) = app.node::<f32>(plugin, case.node_config()).expect("a node");
    // Not prepared yet: the plugin has no node.
    app.signal_server(plugin, "-STOP");
    app.set(plugin, hosting.param(GAIN), 0.25);
    std::thread::sleep(Duration::from_millis(100));
    let mut player = Player::new(&mut node);
    let losses = app.losses(plugin);
    assert_eq!(player.play(&[]), [0.0; BLOCK]);
    app.signal_server(plugin, "-CONT");
    assert_eq!(losses.blocks.get().total(), 1);
}

/// The events of three blocks, each within the plugin's room, come in one after a restart.
#[cfg(target_os = "linux")]
fn no_note_hangs_where_kept_events_pass_the_plugins_room(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::NOTES);
    case.own_server = true;
    case.in_events = 16;
    let Made {
        mut node,
        plugin,
        losses,
        ..
    } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    let turns: Vec<_> = (0..10)
        .map(|i| timed(0, note(control_change(1, i))))
        .collect();
    let mut first = vec![timed(0, note(note_on(60, 0x8000)))];
    first.extend(turns.iter().copied());
    player.play(&[]);
    during_a_restart(app, plugin, || {
        player.play(&first);
        player.play(&turns);
        player.play(&[timed(0, note(note_off(60)))]);
    });
    assert_eq!(player.play(&[]), [60.0; BLOCK]);
    assert_eq!(player.play(&[]), [0.0; BLOCK]);
    assert_eq!(losses.input.get(), Losses::ZERO);
}

fn a_note_off_past_the_plugins_room_comes_in_the_next_block(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::NOTES);
    case.in_events = 16;
    let Made {
        mut node, losses, ..
    } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    assert_eq!(
        player.play(&[timed(0, note(note_on(60, 0x8000)))]),
        [60.0; BLOCK]
    );
    let mut events: Vec<_> = (0..20)
        .map(|i| timed(0, note(control_change(1, i))))
        .collect();
    events.push(timed(0, note(note_off(60))));
    player.play(&events);
    assert_eq!(player.play(&[]), [0.0; BLOCK]);
    // The plugin got them all, late.
    assert_eq!(losses.input.get(), Losses::ZERO);
}

/// With no node no block reaches the mark of a value the controller set.
fn a_value_set_with_no_node_is_flushed(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL | word::MANUAL_GAIN);
    case.own_server = true;
    let plugin = app.load::<f32>(&case);
    std::thread::sleep(Duration::from_millis(100));
    app.set(plugin, hosting.param(GAIN), 0.25);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(app.finish(plugin).of(Kind::Flush).count(), 1);
}

/// A node whose processor a renderer has taken up, which `NodeRig` does not say by itself.
#[cfg(target_os = "linux")]
struct TakenUp(PluginNodeOf<f32>);

#[cfg(target_os = "linux")]
impl Node<f32> for TakenUp {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let (declaration, mut processor) = self.0.prepare(cx)?;
        processor.adopted(Generation::new(0));
        Ok((declaration, processor))
    }
}

#[cfg(target_os = "linux")]
fn a_node_that_no_longer_plays_drops_what_it_kept(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::NOTES);
    case.own_server = true;
    let Made {
        mut node,
        plugin,
        losses,
        ..
    } = app.make::<f32>(&case);
    let mut old = Player::new(&mut node);
    old.play(&[]);
    during_a_restart(app, plugin, || {
        old.play(&[timed(0, note(note_on(60, 0x8000)))]);
    });
    let (node, _) = app.node::<f32>(plugin, case.node_config()).expect("a node");
    // A graph takes a plan with the new node, which takes the plugin over.
    let mut node = TakenUp(node);
    let _new = NodeRig::prepare(&mut node, RenderConfig::default()).expect("it prepares");
    old.play(&[]);
    assert_eq!(losses.input.get().total(), 1);
}

#[cfg(target_os = "linux")]
fn a_restart_whose_server_ends_answers_its_calls(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    case.own_server = true;
    let plugin = app.make::<f32>(&case).plugin;
    app.signal_server(plugin, "-STOP");
    let answers = app.kill_during_a_restart(plugin);
    assert!(!answers.contains("Timeout"), "{answers}");
}

fn a_count_of_the_nodes_is_not_counted_again_after_a_restart(app: &App, hosting: Hosting) {
    let case = case(hosting, word::LEVEL);
    let Made {
        mut node,
        plugin,
        losses,
        ..
    } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    let clock = Message::System(
        tutti_ump::Group::MIN,
        system::Message::RealTime(system::RealTime::TimingClock),
    )
    .into();
    player.play(&[timed(0, clock)]);
    assert_eq!(losses.unsupported.get().total(), 1);
    let layout = app.activation(plugin).layout().clone();
    app.set_layout(plugin, layout).expect("it restarts");
    player.play(&[]);
    assert_eq!(losses.unsupported.get().total(), 1);
}

/// Sixty controller changes, more than a plugin with room for one takes in a block.
fn controller_flood() -> Vec<Timed<Ump>> {
    (0..60)
        .map(|i| timed(0, note(control_change(1, i))))
        .collect()
}

/// The plugin starts notes of its own; more events then wait for room than there is place for, and
/// the plugin is reset, after which it sends no note-off for them.
fn a_reset_for_overflow_ends_the_notes_on_the_wires(app: &App, hosting: Hosting) {
    if !has_room_to_overflow(hosting) {
        return;
    }
    let mut case = case(hosting, word::EMIT);
    case.in_events = 1;
    let Made { mut node, .. } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    let flood = controller_flood();
    let mut heard = Vec::new();
    for _ in 0..40 {
        player.play(&flood);
        heard.extend(player.notes_out().into_iter().map(|(_, _, what)| what));
    }
    let on = heard.iter().filter(|(what, _)| *what == "on").count();
    let off = heard.iter().filter(|(what, _)| *what == "off").count();
    // The plugin itself ends one of the two it starts each block; the reset ends what sounds.
    assert!(
        off > 40,
        "the reset ended none of the notes on the wire: {on} on, {off} off"
    );
}

/// The events that waited for room and were thrown away at the reset are lost, and counted.
fn the_events_thrown_away_at_a_reset_are_counted(app: &App, hosting: Hosting) {
    if !has_room_to_overflow(hosting) {
        return;
    }
    let mut case = case(hosting, word::NOTES);
    case.in_events = 1;
    let Made {
        mut node, losses, ..
    } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    let flood = controller_flood();
    // Sixty in and one out a block: the 1024 places are full in the eighteenth.
    for _ in 0..18 {
        player.play(&flood);
    }
    player.play(&[]);
    assert_eq!(losses.input.get().total(), 18 * 60 - 18);
}

/// Whether controller changes can pass the room for events: a VST 3 plugin takes them as parameter
/// changes, and one in your process has room for those.
fn has_room_to_overflow(hosting: Hosting) -> bool {
    hosting.format != Format::Au && (hosting.format != Format::Vst3 || hosting.in_server)
}

/// A node that holds a Note Off for a restarting plugin is removed.
#[cfg(target_os = "linux")]
fn the_kept_events_of_a_removed_node_are_counted(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::NOTES);
    case.own_server = true;
    let Made {
        mut node,
        plugin,
        losses,
        ..
    } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    player.play(&[timed(0, note(note_on(60, 0x8000)))]);
    during_a_restart(app, plugin, || {
        player.play(&[timed(0, note(note_off(60)))]);
        let output = OutputFrame::new(
            Frame::new(player.frame),
            Alignment::new(Samples::ZERO),
            Arrival::new(Samples::ZERO),
        );
        player
            .rig
            .end(Samples::new(BLOCK), output)
            .expect("it ends");
    });
    assert_eq!(
        losses.input.get().total(),
        1,
        "the Note Off that was dropped"
    );
}

/// A node holds a Note Off for a restarting plugin whose server then ends.
#[cfg(target_os = "linux")]
fn the_kept_events_of_a_server_that_ended_are_counted(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::NOTES);
    case.own_server = true;
    let Made {
        mut node,
        plugin,
        losses,
        ..
    } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    player.play(&[timed(0, note(note_on(60, 0x8000)))]);
    app.signal_server(plugin, "-STOP");
    app.start_restart(plugin);
    std::thread::sleep(Duration::from_millis(200));
    player.play(&[timed(0, note(note_off(60)))]);
    app.kill_server(plugin);
    app.wait_for(plugin, |event| matches!(event, PluginEvent::Ended { .. }));
    player.play(&[]);
    assert_eq!(
        losses.input.get().total(),
        1,
        "the Note Off that was dropped"
    );
}

/// A state the plugin refuses, and a port configuration it lacks.
fn a_plugin_that_is_not_taken_is_handed_back(app: &App, hosting: Hosting) {
    let render = RenderConfig::default();
    let mut not_a_state = State::default();
    not_a_state.component = b"not a state".to_vec();
    let made = app.make::<f32>(&case(hosting, word::LEVEL));
    let saved = app.save(made.plugin).with_state(not_a_state);
    assert!(app.open(saved, hosting).is_err());
    let unusable = vec![PluginSettings::new().with_port_config(PortConfigId::new(987_654))];
    let failures = app.hand_over_until_it_is_taken(hosting, unusable, HostedConfig::new(&render));
    assert_eq!(failures.len(), 1);
}

/// The plugin says which file it came from, so the crate needs not to have loaded it.
fn a_plugin_handed_over_is_saved_with_its_file(app: &App, hosting: Hosting) {
    let (plugin, file) = app.hand_over(hosting);
    let saved = app.save(plugin);
    assert_eq!(saved.path, file);
    let opened = app.open(saved, hosting).expect("it loads");
    assert_eq!(app.save(opened).path, file);
}

/// After the file is loaded too: the state and the ports are refused by the plugin in it.
fn a_load_that_fails_says_which_file(app: &App, hosting: Hosting) {
    let (plugin, file) = app.hand_over(hosting);
    let saved = app.save(plugin);
    let names = file.map_or_else(|| saved.id.to_string(), |file| file.display().to_string());
    let mut not_a_state = State::default();
    not_a_state.component = b"not a state".to_vec();
    let error = app.try_open(saved.with_state(not_a_state), hosting);
    let error = error.expect_err("a refusal").to_string();
    assert!(error.contains(&names), "{error}");
    let unusable = vec![PluginSettings::new().with_port_config(PortConfigId::new(987_654))];
    let render = RenderConfig::default();
    let failures = app.hand_over_until_it_is_taken(hosting, unusable, HostedConfig::new(&render));
    let error = &failures[0].1;
    assert!(error.contains(&names), "{error}");
    // An Audio Unit has no file.
    if hosting.format != Format::Au {
        let extension = if hosting.format == Format::Clap {
            "clap"
        } else {
            "vst3"
        };
        let nowhere = PathBuf::from(format!("/no-such-folder/Missing.{extension}"));
        let error = app.load_error(nowhere.clone(), hosting);
        assert!(error.contains(&nowhere.display().to_string()), "{error}");
    }
}

/// The test plugin's activation waits while a file beside it is there.
fn a_plugin_says_that_it_restarts(app: &App, hosting: Hosting) {
    // An Audio Unit has no file to put one beside.
    if hosting.format == Format::Au {
        return;
    }
    // A copy of its own: the gate holds every instance of a file.
    let folder = tempfile::tempdir().expect("a folder");
    let file = app.install_apart(hosting.format, folder.path());
    let mut apart = case(hosting, word::LEVEL);
    apart.file = Some(file.clone());
    apart.own_server = true;
    // A queue of its own: the gate holds the thread that serves it, and the other tests wait for
    // theirs on the main thread, which would then not come to open the gate.
    let (plugin, queue, _graph) = app.load_unserved::<f32>(&apart);
    assert_eq!(app.plugin_state(plugin), "Running");
    let beside = |suffix: &str| {
        let mut path = file.clone().into_os_string();
        path.push(suffix);
        PathBuf::from(path)
    };
    let (gate, waiting) = (beside(".activate-gate"), beside(".activate-waiting"));
    std::fs::write(&gate, []).expect("a gate");

    model::served(&queue, || {
        let layout = app.activation(plugin).layout().clone();
        let mut restarted = app.ask_layout(plugin, layout);
        let end = Instant::now() + LIMIT;
        while !waiting.exists() {
            assert!(Instant::now() < end, "it is not activated again");
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(app.plugin_state(plugin), "Restarting");

        std::fs::remove_file(&gate).expect("the gate opens");
        restarted
            .wait_timeout(LIMIT)
            .expect("it is activated again");
        assert_eq!(app.plugin_state(plugin), "Running");
    });
}

/// As `restore` leaves it out, so does a load.
fn a_value_the_plugin_no_longer_has_is_left_out(app: &App, hosting: Hosting) {
    let made = app.make::<f32>(&case(hosting, word::LEVEL));
    let mut saved = app.save(made.plugin);
    let mut state = saved.state.take().expect("a state");
    state.pending.push((ParamId::new(987_654), normalized(0.5)));
    assert!(app.open(saved.with_state(state), hosting).is_ok());
}

/// What the app lists to save and to show: not a meter, which it cannot change, and not what the
/// plugin hides.
fn only_what_can_be_changed_is_listed(app: &App, hosting: Hosting) {
    let plugin = app.load::<f32>(&case(hosting, word::LEVEL));
    let listed = app.controls(plugin).params();
    let listed: Vec<_> = listed.iter().map(|param| param.name().to_owned()).collect();
    assert_eq!(listed, ["Gain", "Mode", "Voices.Filter.Tone"]);
    for unlisted in [METER, HIDDEN] {
        assert!(app.find(plugin, hosting.param(unlisted)).is_some());
    }
}

fn saves_beside_writes_all_come_back(app: &App, hosting: Hosting) {
    let Made {
        mut node, plugin, ..
    } = app.make::<f32>(&case(hosting, word::LEVEL));
    let mut player = Player::new(&mut node);
    // Enough for a save to meet the work that takes an answer, several times over.
    for turn in 0..8000 {
        let value = if turn % 2 == 0 { 0.25 } else { 0.5 };
        app.set(plugin, hosting.param(GAIN), value);
        if turn % 4 == 0 {
            player.play(&[]);
        }
        app.save_or_die(plugin);
    }
}

fn a_restore_never_plays_the_state_alone(app: &App, hosting: Hosting) {
    // The values that go over the state: that of a parameter a signal moves, and every one of a
    // state that is not of the moment.
    for is_driven in [true, false] {
        let mut case = case(hosting, word::LEVEL);
        case.own_server = hosting.in_server;
        if is_driven {
            case.inputs = vec![(GAIN, 0.25)];
        }
        // The state has .25, and the value beside it is .75.
        let saved = {
            let Made {
                mut node, plugin, ..
            } = app.make::<f32>(&case);
            app.set(plugin, hosting.param(GAIN), 0.25);
            Player::new(&mut node).play(&[]);
            let mut saved = app.save(plugin);
            app.drop_plugin(plugin);
            saved.has_current_state = is_driven;
            let gain = saved
                .parameters
                .iter_mut()
                .find(|p| p.id == hosting.param(GAIN))
                .expect("a gain");
            assert_eq!(gain.has_control_input, is_driven);
            gain.value = normalized(0.75);
            saved
        };
        let Made {
            mut node, plugin, ..
        } = app.make::<f32>(&case);
        app.set(plugin, hosting.param(GAIN), 0.5);
        let mut player = Player::new(&mut node);
        assert_eq!(player.play(&[]), [-6.0; BLOCK]);
        for _ in 0..20 {
            app.restore_while(plugin, saved.clone(), || {
                let heard = player.play(&[])[0];
                // Before it, silent for it, or after it: never -9, the state alone.
                assert!([-6.0, 0.0, -3.0].contains(&heard), "{heard} {is_driven}");
            });
            assert_eq!(player.play(&[]), [-3.0; BLOCK]);
        }
    }
}

fn a_save_leaves_a_driven_parameter_as_it_sounds(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    case.inputs = vec![(GAIN, 0.25)];
    let Made {
        mut node,
        plugin,
        control_inputs,
        ..
    } = app.make::<f32>(&case);
    let mut player = Player::new(&mut node);
    player.silent = false;
    let mut signal = player.rig.audio_input_mut(control_inputs[0]);
    signal.plane_mut(0)[..BLOCK].fill(0.25);
    player.play(&[]);
    // The signal adds to the value; the CLAP test plugin records it and does not apply it.
    let heard = player.play(&[]);
    let is_applied = hosting.format != Format::Clap;
    assert_eq!(heard, [if is_applied { -6.0 } else { -9.0 }; BLOCK]);
    app.set(plugin, hosting.param(GAIN), 0.25);
    app.save(plugin);
    for _ in 0..3 {
        assert_eq!(player.play(&[]), heard);
    }
}

fn a_restore_brings_back_the_ports_it_was_saved_with(app: &App, hosting: Hosting) {
    let plugin = app.load::<f32>(&case(hosting, word::LEVEL));
    let before = app.activation(plugin);
    let saved = app.save(plugin);
    let layout = before.layout().clone();
    let channels = layout.inputs()[1].is_none().then_some(ChannelMap::MONO);
    let other = layout
        .clone()
        .with(Direction::Input, 1, channels)
        .expect("an aux input");
    app.set_layout(plugin, other).expect("the port is switched");
    assert_ne!(app.activation(plugin).layout(), &layout);
    app.restore(plugin, saved);
    assert_eq!(app.activation(plugin).layout(), &layout);
    assert_eq!(app.activation(plugin).ports(), before.ports());
}

fn a_placeholder_passes_no_input_but_the_main_one(app: &App, hosting: Hosting) {
    let case = case(hosting, word::LEVEL);
    let plugin = app.load::<f32>(&case);
    let mut saved = app.save(plugin);
    app.drop_plugin(plugin);
    // As of a plugin whose first input is a sidechain.
    saved.ports.audio_inputs[0].role = PortRole::Aux;
    let stand_in = app.stand_in(saved, hosting);
    let (mut node, _) = app
        .node::<f32>(stand_in, case.node_config())
        .expect("a node");
    let mut player = Player::new(&mut node);
    player.silent = false;
    let first = Declaration::new().audio_input(ChannelMap::MONO);
    player.rig.audio_input_mut(first).plane_mut(0)[..BLOCK].fill(0.5);
    assert_eq!(player.play(&[]), [0.0; BLOCK]);
}

fn a_plugin_that_could_not_restart_is_saved_after_it_ended(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    case.own_server = hosting.in_server;
    let plugin = app.load::<f32>(&case);
    app.set(plugin, hosting.param(GAIN), 0.25);
    // From here on the plugin refuses to be activated.
    app.script(plugin, word::LEVEL | 1 << 6, 0.0);
    let layout = app.activation(plugin).layout().clone();
    app.set_layout(plugin, layout)
        .expect_err("it does not activate");
    assert!(app.plugin_state(plugin).starts_with("Ended"));
    let saved = app.save(plugin);
    assert!(!saved.has_current_state && saved.state.is_some());
    let gain = saved
        .parameters
        .iter()
        .find(|p| p.id == hosting.param(GAIN));
    assert_eq!(gain.expect("a gain").value, normalized(0.25));
    // It is loaded again to be asked for the same state, which it refuses to run with: an
    // error of that, and not of a plugin that is closed.
    assert!(matches!(app.try_reload(plugin), Err(kind) if kind != ErrorKind::Gone));
}

fn a_restored_state_is_what_an_ended_plugin_is_saved_with(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    case.own_server = true;
    let plugin = app.load::<f32>(&case);
    app.set(plugin, hosting.param(GAIN), 0.25);
    let first = app.save(plugin);
    app.set(plugin, hosting.param(GAIN), 0.75);
    app.save(plugin);
    app.restore(plugin, first.clone());
    app.kill_server(plugin);
    app.wait_for(plugin, |event| matches!(event, PluginEvent::Ended(_)));
    assert_eq!(app.save(plugin).state, first.state);
}

fn a_write_after_a_restore_was_asked_for_wins(app: &App, hosting: Hosting) {
    let saved = saved_with_a_newer_gain(app, hosting);
    let mut case = case(hosting, word::LEVEL);
    case.own_server = true;
    let (plugin, queue, _graph) = app.load_unserved::<f32>(&case);
    let mut reply = app.start_restore(plugin, saved);
    app.set(plugin, hosting.param(GAIN), 0.5);
    let served = queue.clone();
    let thread = std::thread::spawn(move || served.run(|failure| panic!("{}", failure.error())));
    let newer = reply.wait_timeout(LIMIT).expect("it is restored");
    assert!(newer.contains(hosting.param(GAIN)), "{newer:?}");
    let cell = app.find(plugin, hosting.param(GAIN)).expect("a gain");
    assert_eq!(cell.load(), normalized(0.5));
    // The work may still be flushing what was set, and a block beside that is silent.
    queue.close();
    thread.join().expect("the queue ends");
    let (mut node, _) = app.node::<f32>(plugin, case.node_config()).expect("a node");
    assert_eq!(Player::new(&mut node).play(&[]), [-6.0; BLOCK]);
}

fn a_save_follows_a_restore_that_is_queued(app: &App, hosting: Hosting) {
    let saved = saved_with_a_newer_gain(app, hosting);
    let mut case = case(hosting, word::LEVEL);
    case.own_server = true;
    let (plugin, queue, _graph) = app.load_unserved::<f32>(&case);
    let restored = app.start_restore(plugin, saved);
    let mut reply = app.ask_save(plugin);
    let served = queue.clone();
    let thread = std::thread::spawn(move || served.run(|failure| panic!("{}", failure.error())));
    let after = reply.wait_timeout(LIMIT).expect("it is saved");
    let gain = after
        .parameters
        .iter()
        .find(|p| p.id == hosting.param(GAIN));
    assert_eq!(gain.expect("a gain").value, normalized(0.75));
    drop(restored);
    queue.close();
    thread.join().expect("the queue ends");
}

#[cfg(target_os = "linux")]
fn a_value_a_block_did_not_process_is_saved(app: &App, hosting: Hosting) {
    // Written before the late block, which takes it, and written during it, which is refused.
    for is_taken in [true, false] {
        let mut case = case(hosting, word::LEVEL);
        case.own_server = true;
        case.limit = Duration::from_millis(2);
        let Made {
            mut node, plugin, ..
        } = app.make::<f32>(&case);
        app.set(plugin, hosting.param(GAIN), 0.25);
        let mut player = Player::new(&mut node);
        player.play(&[]);
        app.save(plugin);
        app.signal_server(plugin, "-STOP");
        if is_taken {
            app.set(plugin, hosting.param(GAIN), 0.75);
            player.play(&[]);
        } else {
            player.play(&[]);
            app.set(plugin, hosting.param(GAIN), 0.75);
            player.play(&[]);
        }
        let process = app.server_process(plugin);
        let resumed = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            send_signal(&process, "-CONT");
        });
        let saved = app.save(plugin);
        resumed.join().expect("it goes on");
        let loaded = app.open(saved, hosting).expect("it loads");
        let cell = app.find(loaded, hosting.param(GAIN)).expect("a gain");
        assert_eq!(cell.load(), normalized(0.75), "taken: {is_taken}");
    }
}

#[cfg(target_os = "linux")]
fn the_last_handle_ends_the_process_of_its_server(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    case.new_process = true;
    for is_served in [true, false] {
        let before = app::child_processes();
        let (plugin, unserved) = if is_served {
            (app.load::<f32>(&case), None)
        } else {
            let (plugin, queue, graph) = app.load_unserved::<f32>(&case);
            (plugin, Some((queue, graph)))
        };
        let started = app::child_processes();
        let started: Vec<_> = started.difference(&before).collect();
        assert_eq!(started.len(), 1, "a server of its own");
        app.drop_plugin(plugin);
        let deadline = Instant::now() + LIMIT;
        while app::child_processes().contains(started[0]) {
            assert!(Instant::now() < deadline, "served: {is_served}");
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(unserved);
    }
}

fn a_bypass_is_kept_when_a_plugin_that_ended_is_loaded_again(app: &App, hosting: Hosting) {
    let mut case = case(hosting, word::LEVEL);
    case.script_value = EXTRA_FLAGS;
    case.own_server = true;
    let plugin = app.load::<f32>(&case);
    app.save(plugin);
    // The state that was saved last does not have it.
    app.set_bypass(plugin, true);
    app.kill_server(plugin);
    app.wait_for(plugin, |event| matches!(event, PluginEvent::Ended(_)));
    app.reload(plugin);
    assert!(app.is_bypassed(plugin));
}

/// A restore that changes the latency leaves the node silent until the app makes a new one:
/// the values get to the plugin without it, and nothing is asked of the plugin again and again.
fn a_restore_under_a_silent_node_settles(app: &App, hosting: Hosting) {
    // With the silent node rendered, and with nothing rendered at all.
    for is_rendered in [true, false] {
        let case = case(hosting, word::LEVEL);
        let Made {
            mut node, plugin, ..
        } = app.make::<f32>(&case);
        let mut player = Player::new(&mut node);
        app.set(plugin, hosting.param(GAIN), 0.25);
        player.play(&[]);
        let mut saved = app.save(plugin);
        let state = saved.state.expect("a state");
        let mut values = app::transcript_of(&state).values;
        values[4] = ASK_LATENCY;
        saved.state = Some(app::with_script(&state, word::DELAY, values));
        app.restore(plugin, saved);
        app.wait_for(plugin, |event| {
            matches!(event, PluginEvent::NeedsNewNode { .. })
        });
        let mut events = Vec::new();
        for _ in 0..40 {
            if is_rendered {
                player.play(&[]);
            }
            std::thread::sleep(Duration::from_millis(5));
            events.extend(app.events(plugin));
        }
        let read = events
            .iter()
            .filter(|event| matches!(event, PluginEvent::ValuesRead { .. }));
        assert!(read.count() <= 1, "{events:?}");
        let after = app.save(plugin);
        let unconfirmed: Vec<_> = after
            .parameters
            .iter()
            .filter(|parameter| parameter.is_unconfirmed)
            .collect();
        assert!(unconfirmed.is_empty(), "{unconfirmed:?}");
    }
}
