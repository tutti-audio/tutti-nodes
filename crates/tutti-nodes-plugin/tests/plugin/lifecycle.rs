//! The transport's rate, late blocks, a server that ends, resting and waking.

use std::num::NonZeroU32;
use std::thread;
use std::time::Duration;

use tutti_events::Timed;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_nodes_contract::midi::{note_off, note_on, timed};
use tutti_nodes_plugin::PluginNodeControls;
use tutti_nodes_plugin::tutti_timeline::tutti_tempo::TempoMap;
use tutti_nodes_plugin::tutti_timeline::{Playback, Transport};
use tutti_plugin_db::Format;
use tutti_plugin_slot::SlotEvent;
use tutti_plugin_types::{Notice, ParamId, State};
use tutti_shared_plugin::transcript::{self, Kind, Saved, field};
use tutti_ump::Ump;
use tutti_units::{Beat, Bpm, Frame, Losses, Normalized, SampleRate, Semitones};

use crate::app::{App, Case, Hosting};
use crate::cases::{BLOCK, OwnNotes, Player, SCRIPT, STATUS_SLEEP, STATUS_TAIL, TAIL, note, word};
use crate::run::NodeRun;

/// The script value with which the test plugin asks for `request_process`.
const ASK_PROCESS: f64 = 14.0 / 255.0;

fn playing(tempo: f64, rate: SampleRate) -> Transport {
    let tempo = TempoMap::constant(Bpm::new(tempo).expect("a tempo"));
    let max_block = RenderConfig::default().max_block().samples();
    Transport::new(tempo, Default::default(), rate, max_block)
        .with_playback(Playback::Playing {
            since: Frame::ZERO,
            from: Beat::ZERO,
        })
        .expect("a finite beat")
}

pub(crate) fn a_transport_of_another_rate_is_refused_and_one_published_later_is_not_told(
    app: &App,
    hosting: Hosting,
) {
    let case = Case::new(hosting, word::HALVE);
    case.transport.publish(playing(90.0, SampleRate::HZ_44100));
    let mut made = app.make::<f32>(&case);
    let error = NodeRig::prepare(&mut made.node, RenderConfig::default()).map(|_| ());
    let error = error.expect_err("a refusal").to_string();
    assert!(
        error.contains("44100 Hz") && error.contains("48000 Hz"),
        "{error}"
    );
    case.transport.publish(playing(120.0, SampleRate::HZ_48000));
    let mut player = Player::new(&mut made.node);
    player.frame = 12_000;
    player.input = 0.5;
    player.play(&[]);
    case.transport.publish(playing(90.0, SampleRate::HZ_44100));
    player.play(&[]);
    assert_eq!(made.controls.losses.transport.get(), Losses::refused(1));
    drop(player);
    let saved = app.recorded::<f32>(made.slot);
    let flag = if hosting.format == Format::Clap {
        1 << 4
    } else {
        1 << 1
    };
    let is_playing: Vec<_> = saved
        .of(Kind::Transport)
        .map(|record| record.id & flag != 0)
        .collect();
    assert_eq!(is_playing, [true, false]);
    let tempo = saved
        .of(Kind::TransportValue)
        .filter(|record| record.id == field::TEMPO)
        .last()
        .map(|record| record.value);
    assert_eq!(tempo, Some(120.0), "the tempo it had");
}

/// The blocks of a plugin that never comes back with one: silent and counted, each once.
pub(crate) fn a_late_block_is_silent_and_counted(app: &App, hosting: Hosting) {
    if !hosting.in_server {
        return;
    }
    let mut case = Case::new(hosting, word::HANG);
    case.own_server = true;
    let slot = app.load::<f32>(&case);
    let config = case
        .node_config()
        .with_block_limit(Duration::from_millis(1));
    let mut made = app.node::<f32>(slot, config).expect("a node");
    let mut player = Player::new(&mut made.node);
    for lost in 1..=3 {
        assert_eq!(player.play(&[]), [0.0; BLOCK]);
        assert_eq!(made.controls.losses.blocks.get().total(), lost);
    }
    app.kill_server(slot);
}

/// The events that come while a server is late reach the plugin once it is back, those of a
/// block cut into pieces too, and the notes go on till then.
pub(crate) fn a_note_off_in_a_late_block_gets_through(app: &App, hosting: Hosting) {
    // Stopping a server takes its process's state from `/proc`.
    if !hosting.in_server || !cfg!(target_os = "linux") {
        return;
    }
    // With a largest block of 16 the note-off is past the piece that is late.
    for largest in [512, 16] {
        let mut case = Case::new(hosting, word::NOTES);
        case.own_server = true;
        case.max_block = largest;
        let slot = app.load::<f32>(&case);
        let config = case.node_config();
        let config = config.with_block_limit(Duration::from_millis(50));
        let mut made = app.node::<f32>(slot, config).expect("a node");
        let mut player = Player::new(&mut made.node);
        player.play(&[timed(0, note(note_on(60, 0x8000)))]);
        app.signal_server(slot, "-STOP");
        let off = [timed(40, note(note_off(60)))];
        if largest == 512 {
            player.play(&[]);
        }
        player.play(&off);
        app.signal_server(slot, "-CONT");
        thread::sleep(Duration::from_millis(100));
        let late = made.controls.losses.blocks.get().total();
        assert_eq!(late, if largest == 512 { 2 } else { 1 });
        player.play(&[]);
        assert_eq!(player.play(&[]), [0.0; BLOCK], "largest block {largest}");
        assert_eq!(made.controls.losses.input.get().total(), 0);
        assert_eq!(made.controls.losses.blocks.get().total(), late);
    }
}

/// A plugin that fails is reset: it is not called again in that block of the graph.
pub(crate) fn a_plugin_that_fails_is_not_called_again_in_that_block(app: &App, hosting: Hosting) {
    let mut case = Case::new(hosting, word::HALVE | word::REFUSE_PROCESS);
    case.max_block = 16;
    let mut made = app.make::<f32>(&case);
    let mut player = Player::new(&mut made.node);
    player.input = 0.5;
    let first = timed(0, note(note_on(60, 0x8000)));
    let heard = player.play(&[first, timed(40, note(note_on(62, 0x8000)))]);
    assert_eq!(heard, [0.0; BLOCK]);
    assert_eq!(made.controls.losses.blocks.get().total(), 1);
    // The second note was never given to it.
    assert_eq!(made.controls.losses.input.get().total(), 1);
    drop(player);
    let saved = app.recorded::<f32>(made.slot);
    assert_eq!(saved.of(Kind::Block).count(), 1);
    // The first went with the block that failed, which the processor counts.
    Player::new(&mut made.node).play(&[]);
    assert_eq!(made.controls.losses.input.get().total(), 2);
}

pub(crate) fn a_limit_without_end_waits_for_the_block(app: &App, hosting: Hosting) {
    let case = Case::new(hosting, word::LEVEL);
    let slot = app.load::<f32>(&case);
    let config = case.node_config().with_block_limit(Duration::MAX);
    let mut made = app.node::<f32>(slot, config).expect("a node");
    // The knob of `Gain` is at 0, -12 dB, as the case loads it.
    assert_eq!(Player::new(&mut made.node).play(&[]), [-12.0; BLOCK]);
    assert_eq!(made.controls.losses.blocks.get().total(), 0);
}

/// The notes a plugin sent end on the wires when its server does.
pub(crate) fn a_server_that_ends_has_its_notes_ended(app: &App, hosting: Hosting) {
    if !hosting.in_server {
        return;
    }
    let own = OwnNotes::in_format(hosting.format);
    let mut case = Case::new(hosting, own.word);
    case.own_server = true;
    let mut made = app.make::<f32>(&case);
    let mut player = Player::new(&mut made.node);
    player.play(&[timed(3, note(note_on(60, 0x8000)))]);
    assert_eq!(player.notes_out(), own.first);
    app.kill_server(made.slot);
    app.poll::<f32>(made.slot, |event, _| {
        matches!(event, Some(SlotEvent::Ended(_)))
    });
    player.play(&[]);
    assert_eq!(player.notes_out(), [(0, "off", own.still_down)]);
    player.play(&[]);
    assert_eq!(player.notes_out(), []);
}

pub(crate) fn the_steady_time_never_goes_back(app: &App, hosting: Hosting) {
    let mut made = app.make::<f32>(&Case::new(hosting, word::HALVE));
    let mut player = Player::new(&mut made.node);
    player.input = 0.5;
    // The graph's frame goes back when a latency elsewhere falls, and on by more than a block
    // when a node was skipped.
    for frame in [1000, 900, 5000] {
        player.frame = frame;
        player.play(&[]);
    }
    drop(player);
    let saved = app.recorded::<f32>(made.slot);
    let times: Vec<_> = saved
        .of(Kind::Block)
        .filter(|record| record.id == BLOCK as u32)
        .map(|record| record.value)
        .collect();
    assert_eq!(times.len(), 3, "{times:?}");
    assert!(
        times.is_sorted_by(|before, after| before < after),
        "{times:?}"
    );
}

fn set_script(controls: &PluginNodeControls, value: f64) {
    let script = controls
        .params
        .param(ParamId::new(SCRIPT))
        .expect("a script");
    script.store(Normalized::new(value).expect("a value"));
}

/// Runs the node until it rests.
fn put_to_rest(controls: &PluginNodeControls, player: &mut Player, format: Format) {
    if format == Format::Clap {
        set_script(controls, STATUS_SLEEP);
        player.play(&[]);
    }
    player.rest(2 * TAIL / BLOCK).expect("it rests");
    player.play(&[]);
    assert!(player.rig.is_skipped(), "it rests");
}

fn restore(app: &App, slot: usize, script: f64) {
    let mut values = [0.0; transcript::VALUES];
    values[SCRIPT as usize] = script;
    let mut state = State::default();
    state.component = transcript::encode(&Saved {
        word: word::HALVE,
        values,
        ..Saved::default()
    });
    app.restore_state::<f32>(slot, state);
}

pub(crate) fn a_restore_wakes_a_node_at_rest(app: &App, hosting: Hosting) {
    let mut made = app.make::<f32>(&Case::new(hosting, word::HALVE));
    let slot = made.slot;
    let mut player = Player::new(&mut made.node);
    for _ in 0..3 {
        put_to_rest(&made.controls, &mut player, hosting.format);
        restore(app, slot, 0.0);
        // A graph would run blocks all the time; this one comes a little later.
        thread::sleep(Duration::from_millis(5));
        player.play(&[]);
        assert!(!player.rig.is_skipped(), "the node stays asleep");
    }
}

/// CLAP `request_process` reaches the node once the slot's events are polled.
pub(crate) fn a_plugin_that_asks_for_a_block_wakes_its_node(app: &App, hosting: Hosting) {
    if hosting.format != Format::Clap {
        return;
    }
    let mut made = app.make::<f32>(&Case::new(hosting, word::HALVE));
    let slot = made.slot;
    let mut player = Player::new(&mut made.node);
    put_to_rest(&made.controls, &mut player, hosting.format);
    // The plugin calls `request_process` as a block gives it this script value. Nothing takes the
    // request until the slot's events are polled, so the node is then let rest again.
    set_script(&made.controls, ASK_PROCESS);
    player.play(&[]);
    put_to_rest(&made.controls, &mut player, hosting.format);
    app.poll::<f32>(slot, |event, _| {
        matches!(event, Some(SlotEvent::Notice(Notice::ProcessRequested)))
    });
    player.play(&[]);
    assert!(!player.rig.is_skipped(), "it is not called");
}

/// An event a block has no room for is counted once, though its processor counts it too.
pub(crate) fn an_event_a_block_refuses_is_counted_once(app: &App, hosting: Hosting) {
    let mut case = Case::new(hosting, word::HALVE);
    case.block_events = NonZeroU32::new(8);
    let mut made = app.make::<f32>(&case);
    let mut player = Player::new(&mut made.node);
    player.play(&[]);
    let struck: Vec<_> = (0..64)
        .map(|key| timed(0, note(note_on(key, 0x8000))))
        .collect();
    player.play(&struck);
    let refused = made.controls.losses.input.get().total();
    assert_eq!(refused, 64 - 8);
    player.play(&[]);
    assert_eq!(made.controls.losses.input.get().total(), refused);
    assert_eq!(made.controls.losses.unsupported.get().total(), 0);
}

/// The slot and the host convert no samples: a plugin that processes only `f32` does not go in a
/// slot of an `f64` graph.
pub(crate) fn a_plugin_without_f64_plays_in_an_f64_graph(app: &App, hosting: Hosting) {
    let mut made = app.make::<f64>(&Case::new(hosting, word::HALVE | word::NO_F64));
    let mut run = NodeRun::new(&mut made.node);
    run.input = 0.5;
    assert_eq!(run.play(BLOCK, &[]), [0.25; BLOCK]);
    assert_eq!(made.controls.losses.blocks.get().total(), 0);
}

pub(crate) fn a_key_struck_twice_is_down_until_both_notes_end(app: &App, hosting: Hosting) {
    let mut made = app.make::<f32>(&Case::new(hosting, word::HALVE));
    let mut player = Player::new(&mut made.node);
    let on = note(note_on(60, 0x8000));
    player.play(&[timed(0, on), timed(0, on), timed(1, note(note_off(60)))]);
    if hosting.format == Format::Clap {
        set_script(&made.controls, STATUS_TAIL);
    }
    assert_eq!(player.rest(2 * TAIL / BLOCK), None);
    player.play(&[timed(0, note(note_off(60)))]);
    assert!(player.rest(2 * TAIL / BLOCK).is_some());
}

/// A xorshift, so that a run is the same each time.
struct Random(u64);

impl Random {
    fn below(&mut self, most: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % most
    }
}

/// Two nodes given the same, one skipped when it says it may be and one run in every block, with
/// notes, bursts of sound and stretches of silence longer than the tail.
pub(crate) fn a_node_that_rests_sounds_as_one_run_in_every_block(app: &App, hosting: Hosting) {
    const RELEASE: u32 = word::NOTES | word::RELEASE_TAIL;
    for script in [word::NOTES, RELEASE, word::DELAY, word::HALVE] {
        let case = Case::new(hosting, script);
        let mut one = app.make::<f32>(&case);
        let mut two = app.make::<f32>(&case);
        // A CLAP plugin rests by its status: have it give that of a tail.
        if hosting.format == Format::Clap {
            set_script(&one.controls, STATUS_TAIL);
            set_script(&two.controls, STATUS_TAIL);
        }
        let mut resting = NodeRun::new(&mut one.node);
        let mut running = NodeRun::new(&mut two.node);
        running.rig.honour_idle(false);
        let mut random = Random(0x9E37_79B9_7F4A_7C15 ^ u64::from(script));
        let (mut keys, mut quiet, mut skipped) = (Vec::<u8>::new(), 0, 0);
        let is_effect = script == word::DELAY || script == word::HALVE;
        for block in 0..600 {
            let frames = [1, 16, 40, 64, 200, 512][random.below(6) as usize];
            if quiet == 0 && random.below(25) == 0 {
                quiet = 60;
            }
            let mut events: Vec<Timed<Ump>> = Vec::new();
            let mut input = 0.0;
            if quiet > 0 {
                quiet -= 1;
                // The stretch begins with every key going up.
                if quiet == 59 {
                    events.extend(keys.drain(..).map(|key| timed(0, note(note_off(key)))));
                }
            } else {
                if random.below(4) == 0 {
                    let key = 40 + random.below(6) as u8;
                    let at = random.below(frames as u64);
                    if let Some(down) = keys.iter().position(|&down_key| down_key == key) {
                        keys.remove(down);
                        events.push(timed(at, note(note_off(key))));
                    } else {
                        keys.push(key);
                        events.push(timed(at, note(note_on(key, 0x8000))));
                    }
                }
                if is_effect && random.below(5) == 0 {
                    input = 0.5;
                }
            }
            (resting.input, running.input) = (input, input);
            let heard = resting.play(frames, &events);
            assert_eq!(
                heard,
                running.play(frames, &events),
                "script {script}, block {block} of {frames} frames"
            );
            skipped += usize::from(resting.rig.is_skipped());
        }
        assert!(skipped > 0, "script {script}: it never rested");
    }
}

/// Events held for a later block and then dropped, as another instance takes the place before
/// there is one.
pub(crate) fn events_held_and_then_dropped_are_counted(app: &App, hosting: Hosting) {
    // A server that is late is what holds events, and stopping one takes `/proc`.
    if !hosting.in_server || !cfg!(target_os = "linux") {
        return;
    }
    let mut case = Case::new(hosting, word::NOTES);
    case.own_server = true;
    let slot = app.load::<f32>(&case);
    let config = case.node_config();
    let config = config.with_block_limit(Duration::from_millis(50));
    let mut made = app.node::<f32>(slot, config).expect("a node");
    let mut player = Player::new(&mut made.node);
    player.play(&[]);
    app.signal_server(slot, "-STOP");
    player.play(&[]);
    player.play(&[
        timed(0, note(note_on(60, 0x8000))),
        timed(1, note(note_on(61, 0x8000))),
    ]);
    app.signal_server(slot, "-CONT");
    thread::sleep(Duration::from_millis(100));
    assert_eq!(made.controls.losses.input.get().total(), 0);
    app.remove::<f32>(slot);
    app.install::<f32>(&case, slot);
    for _ in 0..3 {
        assert_eq!(player.play(&[]), [0.0; BLOCK]);
    }
    assert_eq!(made.controls.losses.input.get().total(), 2);
}

/// A node of an offline graph waits for each block of its plugin.
pub(crate) fn an_offline_render_plays_every_block(app: &App, hosting: Hosting) {
    let mut case = Case::new(hosting, word::NOTES);
    case.offline = true;
    let mut made = app.make::<f32>(&case);
    let config = RenderConfig::default();
    let config = RenderConfig::new(
        config.sample_rate(),
        config.max_block(),
        RenderMode::Offline,
    );
    let mut run = NodeRun::with_config(&mut made.node, config);
    let first = run.play(BLOCK, &[timed(0, note(note_on(60, 0x8000)))]);
    assert_eq!(first, [60.0; BLOCK]);
    for _ in 0..20 {
        assert_eq!(run.play(BLOCK, &[]), [60.0; BLOCK]);
    }
    assert_eq!(made.controls.losses.blocks.get().total(), 0);
}

/// A note that comes while another thread has the plugin, which has ended its notes since the
/// node's last block: the note is kept for the next block, and is the node's to end.
pub(crate) fn a_note_kept_by_a_busy_gap_is_ended_with_the_node(app: &App, hosting: Hosting) {
    let case = Case::new(hosting, word::NOTES);
    let mut first = app.make::<f32>(&case);
    let mut player = Player::new(&mut first.node);
    player.play(&[]);
    // A new activation, which moves the notes epoch. No note is down for it: a CLAP plugin keeps
    // one over it.
    app.restore::<f32>(hosting.format, first.slot, word::NOTES);
    // Made before the next node's, so that its block is the last one before that node's first.
    let mut other = app.processor::<f32>(first.slot);
    let config = case.node_config().continuing(&first.controls);
    let mut next = app.node::<f32>(first.slot, config).expect("a node");
    let mut player = Player::new(&mut next.node);
    other.with_block(&mut || {
        player.play(&[timed(0, note(note_on(61, 0x8000)))]);
    });
    assert_eq!(next.controls.losses.blocks.get().total(), 1, "no busy gap");
    // The sound fades back in after the gap.
    player.play(&[]);
    assert_eq!(player.play(&[]), [61.0; BLOCK]);
    // A node with another bend range ends what the one before it was given.
    let config = case.node_config().continuing(&next.controls);
    let config = config.with_bend_range(Semitones::new(12.0));
    let mut third = app.node::<f32>(first.slot, config).expect("a node");
    let mut player = Player::new(&mut third.node);
    player.play(&[]);
    assert_eq!(player.play(&[]), [0.0; BLOCK]);
}
