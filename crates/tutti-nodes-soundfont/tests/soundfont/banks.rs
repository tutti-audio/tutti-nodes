//! Another bank for an instrument that plays.
//!
//! One bank sounds its sample at half of full scale and the other at a quarter, so the level of
//! the output says which bank each sounding note has.

use std::sync::{Arc, Weak};

use tutti_events::Timed;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    Alignment, Arrival, BackgroundWork, Node, OutputFrame, PrepareError, RenderConfig,
};
use tutti_nodes_contract::allocates_nothing;
use tutti_nodes_contract::midi::{first_address, midi1_ump, midi2_ump, timed};
use tutti_nodes_instrument::REPLIES_PER_BLOCK;
use tutti_nodes_soundfont::{
    BanksInUse, SoundFontConfig, SoundFontControls, SoundFontInstrument, SoundFontLosses,
    soundfont_instrument,
};
use tutti_soundfont::Bank;
use tutti_ump::midi1::{MidiChannel, U7, channel_voice};
use tutti_ump::{Address, Group, Ump};
use tutti_units::{Amplitude, Frame, Losses, Samples, Semitones};
use tutti_universal_sysex::tuning::KeyTable;
use tutti_voice_allocation::VoiceConfig;

use crate::support::{
    BLOCK, HALF, QUARTER, SINE, config, control, file, load, off, on, on_to, one, preset, request,
    rules, serve, zone,
};

/// The blocks by which every gain has arrived and a released note has ended.
const BLOCKS: usize = 30;

fn half() -> Arc<Bank> {
    one(vec![zone((0, 127), HALF, &[])])
}

fn quarter() -> Arc<Bank> {
    one(vec![zone((0, 127), QUARTER, &[])])
}

/// An instrument run one block at a time, between calls of its [`SoundFontControls`].
struct Played {
    node: SoundFontInstrument,
    controls: SoundFontControls,
    rig: NodeRig<f64>,
    /// The node's work, which [`serve`](Self::serve) runs as a graph would.
    work: Box<dyn BackgroundWork>,
    frame: u64,
}

impl Played {
    fn new(bank: Arc<Bank>) -> Self {
        let (node, controls) = soundfont_instrument(config(rules()), bank);
        let mut played = Self::over(node, controls, 0);
        played.rig.honour_idle(true);
        played
    }

    /// Prepares `node`, whose first block here is at `frame`.
    fn over(mut node: SoundFontInstrument, controls: SoundFontControls, frame: u64) -> Self {
        let rig = NodeRig::prepare(&mut node, RenderConfig::default()).unwrap();
        let work = Node::<f64>::take_work(&mut node).expect("a node rendered live has work");
        Self {
            node,
            controls,
            rig,
            work,
            frame,
        }
    }

    /// Runs the node's work until it has nothing to do at once.
    fn work(&mut self) {
        let failures = serve(self.work.as_mut());
        assert!(failures.is_empty(), "{failures:?}");
    }

    /// Runs a block with `events` at its first frame, and returns its last frame's left sample.
    fn block(&mut self, events: &[Timed<Ump>]) -> f64 {
        let frames = Samples::new(BLOCK);
        let port = self
            .rig
            .declaration()
            .event_inputs()
            .iter()
            .next()
            .unwrap()
            .0;
        let slots = self.rig.event_input_mut(port);
        slots.clear();
        for event in events {
            let mut into = slots.events_mut(frames);
            into.push(Timed {
                offset: Samples::ZERO,
                value: event.value,
            })
            .expect("room for it");
        }
        let output = OutputFrame::new(
            Frame::new(self.frame),
            Alignment::new(Samples::ZERO),
            Arrival::new(Samples::ZERO),
        );
        // The level control input gives nothing, so an idle node is skipped.
        let level = self
            .rig
            .declaration()
            .audio_inputs()
            .iter()
            .next()
            .unwrap()
            .0;
        self.rig.silence_audio_input(level);
        let rig = &mut self.rig;
        allocates_nothing(|| rig.run(frames, output)).unwrap();
        self.frame += BLOCK as u64;
        self.left()[BLOCK - 1]
    }

    /// The left output of the last block.
    fn left(&self) -> &[f64] {
        let port = self
            .rig
            .declaration()
            .audio_outputs()
            .iter()
            .next()
            .unwrap()
            .0;
        &self.rig.audio_output(port).iter().next().unwrap()[..BLOCK]
    }

    /// The left output of `count` blocks, `events` in the first.
    fn blocks(&mut self, events: &[Timed<Ump>], count: usize) -> Vec<f64> {
        let mut out = Vec::new();
        for at in 0..count {
            self.block(if at == 0 { events } else { &[] });
            out.extend_from_slice(self.left());
        }
        out
    }

    /// Runs [`BLOCKS`] blocks, `events` in the first, and returns the level they end on.
    fn steady(&mut self, events: &[Timed<Ump>]) -> f64 {
        let mut level = self.block(events);
        for _ in 1..BLOCKS {
            level = self.block(&[]);
        }
        level
    }

    /// Sets `bank` and keeps only a weak end of it.
    fn set(&mut self, bank: Arc<Bank>) -> Weak<Bank> {
        let weak = Arc::downgrade(&bank);
        self.controls.set(bank);
        weak
    }

    /// Runs the work twice with a block between: the second frees what the first let go of, which
    /// the block before it may have borrowed.
    fn let_go(&mut self) {
        self.work();
        self.block(&[]);
        self.work();
    }
}

fn near(got: f64, want: f64, what: &str) {
    assert!((got - want).abs() < 1e-4, "{what}: got {got}, want {want}");
}

/// The level of one note of the bank [`half`].
fn one_note() -> f64 {
    let level = Played::new(half()).steady(&[on(0, 60, 127)]);
    assert!(level > 0.05, "{level}");
    level
}

#[test]
fn a_note_keeps_its_bank_and_the_next_note_sounds_the_new_one() {
    let note = one_note();
    let mut played = Played::new(half());
    played.steady(&[on(0, 60, 127)]);
    played.set(quarter());
    near(played.steady(&[]), note, "the note that sounds");
    near(
        played.steady(&[on(0, 62, 127)]),
        1.5 * note,
        "and a new one",
    );
}

#[test]
fn a_bank_is_let_go_after_its_last_note_and_not_before() {
    let first = half();
    let weak = Arc::downgrade(&first);
    let mut played = Played::new(first);
    let note = played.steady(&[on(0, 60, 127)]);
    let second = played.set(quarter());
    played.let_go();
    assert!(weak.upgrade().is_some(), "its note sounds");
    near(played.steady(&[]), note, "the note");

    near(played.steady(&[off(0, 60)]), 0.0, "released");
    played.let_go();
    assert!(weak.upgrade().is_none(), "no note sounds it");
    assert!(second.upgrade().is_some(), "new notes sound it");
}

#[test]
fn a_pedalled_note_keeps_its_own_bank_and_no_later_one() {
    let first = half();
    let weak = Arc::downgrade(&first);
    let mut played = Played::new(first);
    let note = played.steady(&[control(0, 64, 127), on(0, 60, 127), off(0, 60)]);
    near(note, one_note(), "the damper keeps it");

    let second = played.set(quarter());
    played.block(&[]);
    let third = played.set(quarter());
    played.let_go();
    assert!(weak.upgrade().is_some(), "the pedalled note's");
    assert!(second.upgrade().is_none(), "no note sounded it");
    assert!(third.upgrade().is_some(), "new notes sound it");

    near(played.steady(&[control(0, 64, 0)]), 0.0, "the pedal is up");
    played.let_go();
    assert!(weak.upgrade().is_none());
}

#[test]
fn a_bank_set_before_the_node_has_run_waits_and_the_latest_wins() {
    let mut played = Played::new(half());
    // The node has the first table: the next is taken at once, and then nothing until it runs.
    played.controls.set(half());
    let waiting = quarter();
    played.controls.set(Arc::clone(&waiting));
    let latest = quarter();
    let set = played.controls.set(Arc::clone(&latest));
    // The latest took its place, and nothing else keeps it.
    assert_eq!(Arc::strong_count(&waiting), 1);
    // The test's, the controls' and the one that waits.
    assert_eq!(Arc::strong_count(&latest), 3, "still waiting");

    // Nothing but the work installs it.
    played.block(&[]);
    near(
        played.steady(&[on(0, 60, 127)]),
        one_note(),
        "the bank before",
    );
    assert!(!played.controls.running().generation.has_reached(set));
    played.work();
    near(
        played.steady(&[on(0, 62, 127)]),
        1.5 * one_note(),
        "and now the latest",
    );
    assert!(played.controls.running().generation.has_reached(set));
}

// Clones of the controls cross threads.
const _: () = {
    const fn shared<T: Clone + Send + Sync>() {}
    shared::<SoundFontControls>();
};

#[test]
fn a_clone_of_the_controls_changes_the_same_node() {
    let mut played = Played::new(half());
    let clone = played.controls.clone();
    played.block(&[]);
    let set = clone.set(quarter());
    near(
        played.steady(&[on(0, 60, 127)]),
        0.5 * one_note(),
        "the clone's bank",
    );
    assert!(played.controls.running().generation.has_reached(set));
}

/// A bank is running once a block ran with it, not when the node is prepared, and stays running
/// since that block when the node is prepared again.
#[test]
fn a_bank_runs_since_the_first_block_that_ran_with_it() {
    let (node, controls) = soundfont_instrument(config(rules()), half());
    let set = controls.set(quarter());
    let mut played = Played::over(node, controls, 1_000);
    assert!(!played.controls.running().generation.has_reached(set));
    played.block(&[]);
    let running = played.controls.running();
    assert!(running.generation.has_reached(set));
    assert_eq!(running.since, Frame::new(1_000));

    let Played {
        node,
        controls,
        rig,
        ..
    } = played;
    drop(rig);
    let mut played = Played::over(node, controls, 5_000);
    played.block(&[]);
    assert_eq!(played.controls.running(), running);
}

#[test]
fn a_sleeping_node_takes_a_bank_set_meanwhile() {
    let mut played = Played::new(half());
    played.block(&[]);
    played.block(&[]);
    assert!(played.rig.is_skipped(), "it sleeps");
    played.set(half());
    played.block(&[]);
    assert!(!played.rig.is_skipped(), "the set woke it");
    // It took that table, so the next does not wait: one more block has it.
    let next = played.controls.set(quarter());
    played.block(&[]);
    assert!(played.controls.running().generation.has_reached(next));
}

#[test]
fn a_program_the_new_bank_lacks_is_silent_until_a_bank_has_it() {
    let with = || {
        load(&file(
            vec![preset(0, 5, 0)],
            vec![vec![zone((0, 127), HALF, &[])]],
        ))
    };
    let mut played = Played::new(with());
    let program = timed(
        0,
        midi1_ump(
            first_address(),
            channel_voice::Message::ProgramChange(U7::new(5).unwrap()),
        ),
    );
    let note = played.steady(&[program, on(0, 60, 127)]);
    assert!(note > 0.05, "{note}");
    near(played.steady(&[off(0, 60)]), 0.0, "released");

    // Program 0 alone, which is not the channel's.
    played.set(quarter());
    near(played.steady(&[on(0, 60, 127)]), 0.0, "no program 5");
    played.set(with());
    near(
        played.steady(&[off(0, 60), on(0, 62, 127)]),
        note,
        "the channel kept its program",
    );
}

#[test]
fn a_reply_past_the_replies_a_block_takes_is_counted() {
    let mut played = Played::new(half());
    assert_eq!(played.controls.losses(), SoundFontLosses::default());
    let events: Vec<_> = (0..=REPLIES_PER_BLOCK).flat_map(|_| request(0)).collect();
    played.block(&events);
    let mut lost = SoundFontLosses::default();
    lost.unsent_replies = Losses::refused(1);
    assert_eq!(played.controls.losses(), lost);
}

#[test]
fn a_fork_has_the_bank_set_last_and_the_level_and_is_apart_from_then_on() {
    // What a note at full velocity sounds, on the left, of a sample at `of` full scale: CC 7 at
    // `volume` multiplies by its square, and a SoundFont pans linearly, so in the centre each side
    // has half.
    let note = |of: f64, volume: f64| of * (volume / 127.0).powi(2) * 0.5;
    let one_voice = VoiceConfig::poly(1.try_into().unwrap());
    let (node, controls) = soundfont_instrument(config(one_voice), half());
    let mut played = Played::over(node, controls, 0);
    // A message the fork does not hear.
    played.steady(&[control(0, 7, 40), on(0, 60, 127)]);
    played.controls.set(quarter());
    played.controls.level.store(Amplitude::clamped(0.5));

    let (node, controls) = played.controls.fork();
    let mut fork = Played::over(node, controls, 0);
    near(fork.steady(&[]), 0.0, "it has no note");
    // One voice, so the second note cuts the first.
    let forked = note(0.25, 100.0) * 0.5;
    near(
        fork.steady(&[on(0, 60, 127), on(0, 62, 127)]),
        forked,
        "the bank set last at the level set",
    );

    played.controls.set(half());
    played.controls.level.store(Amplitude::UNITY);
    fork.work();
    near(fork.steady(&[on(0, 64, 127)]), forked, "as it was");

    fork.controls.set(quarter());
    fork.controls.level.store(Amplitude::clamped(0.25));
    // A block takes the table there is, and the work then hands over the one that waits.
    played.block(&[]);
    played.work();
    near(
        played.steady(&[on(0, 65, 127)]),
        note(0.5, 40.0),
        "the original's own bank and level",
    );
}

/// A fork, prepared, of a node made with `config` over `bank`.
fn forked(config: SoundFontConfig, bank: Arc<Bank>) -> Played {
    let (_node, controls) = soundfont_instrument(config, bank);
    let (node, controls) = controls.fork();
    Played::over(node, controls, 0)
}

/// Key 60 in the tuning sounds the pitch of key 72: the sine of 480 Hz an octave up.
#[test]
fn a_fork_starts_in_the_tuning() {
    let table = KeyTable::from_pitches(|key| {
        (key.get() <= 115).then(|| Semitones::new(f64::from(key.get()) + 12.0))
    })
    .expect("pitches an entry can name");
    let config = SoundFontConfig {
        tuning: Some(table),
        ..config(rules())
    };
    let mut fork = forked(config, one(vec![zone((0, 127), SINE, &[])]));
    let mut left = fork.blocks(&[on(0, 60, 127)], 400);
    left.drain(..4_800);
    let crossings: Vec<usize> = (1..left.len())
        .filter(|&at| left[at - 1] < 0.0 && left[at] >= 0.0)
        .collect();
    let (first, last) = (crossings[0], crossings[crossings.len() - 1]);
    let hz = (crossings.len() - 1) as f64 * 48_000.0 / (last - first) as f64;
    assert!((hz - 960.0).abs() < 0.5, "{hz} Hz");
}

/// The level of a note at full velocity of [`half`] with everything else at its start: CC 7 at 100
/// multiplies by its square, and a SoundFont pans linearly, so in the centre each side has half.
fn note_of_half() -> f64 {
    0.5 * (100.0_f64 / 127.0).powi(2) * 0.5
}

#[test]
fn a_fork_plays_its_channel_alone() {
    let config = SoundFontConfig {
        channel: Some(MidiChannel::new(2).unwrap()),
        ..config(rules())
    };
    let mut fork = forked(config, half());
    near(fork.steady(&[on_to(0, 0, 60, 127)]), 0.0, "another channel");
    near(
        fork.steady(&[on_to(0, 2, 62, 127)]),
        note_of_half(),
        "its channel",
    );
}

#[test]
fn a_fork_reads_its_group_alone() {
    let second = Group::new(1).unwrap();
    let config = SoundFontConfig {
        group: second,
        ..config(rules())
    };
    let mut fork = forked(config, half());
    near(fork.steady(&[on(0, 60, 127)]), 0.0, "the first Group");
    let address = Address {
        group: second,
        channel: MidiChannel::MIN,
    };
    let message = tutti_nodes_contract::midi::note_on(62, u16::MAX);
    near(
        fork.steady(&[timed(0, midi2_ump(address, message))]),
        note_of_half(),
        "its Group",
    );
}

#[test]
fn a_second_processor_is_refused_by_name() {
    let mut played = Played::new(half());
    let error = NodeRig::<f64>::prepare(&mut played.node, RenderConfig::default())
        .expect_err("the first processor lives");
    let PrepareError::Failed(reason) = error else {
        panic!("{error}");
    };
    assert!(reason.is::<BanksInUse>(), "{reason}");

    let Played {
        node,
        controls,
        rig,
        ..
    } = played;
    drop(rig);
    // With no processor the bank changes at once, and the next one starts on it.
    let second = quarter();
    controls.set(Arc::clone(&second));
    controls.set(Arc::clone(&second));
    let mut played = Played::over(node, controls, 0);
    near(
        played.steady(&[on(0, 60, 127)]),
        0.5 * one_note(),
        "the bank set",
    );
}
