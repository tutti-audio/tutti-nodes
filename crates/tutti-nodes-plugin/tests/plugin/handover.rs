//! A node and the one that goes on from it, control inputs, and a node made before its plugin.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use tutti_events::Timed;
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::NodeRig;
use tutti_nodes_contract::midi::{control_change, first_address, midi2_ump, note_on, timed};
use tutti_plugin_db::Format;
use tutti_plugin_types::ParamId;
use tutti_shared_plugin::transcript::Kind;
use tutti_ump::function_block::GroupsSpanned;
use tutti_ump::midi2::ChannelVoice;
use tutti_ump::{Address, Group, Message, Ump};
use tutti_units::{Normalized, Semitones};

use crate::app::{App, Case, Hosting, LIMIT, Made, PluginNodeOf};
use crate::cases::{BLOCK, GAIN, SCRIPT, note, word};
use crate::run::NodeRun;

/// The test plugin's `Tone` parameter, by its id in CLAP and VST 3.
const TONE: u32 = 5;
/// The script by which `Tone` changes the latency, as a knob, and the plugin asks for a restart.
const LATENCY_KNOB: f64 = 124.0 / 255.0;
/// The frames that adds.
const LATENCY_STEP: usize = 64;

fn in_group_2(message: ChannelVoice) -> Ump {
    let address = Address {
        group: Group::new(1).expect("the second group"),
        channel: tutti_midi1::MidiChannel::MIN,
    };
    Ump::from(Message::midi2(address, message))
}

fn struck(key: u8) -> [Timed<Ump>; 1] {
    [timed(0, note(note_on(key, 0x8000)))]
}

fn continued(app: &App, case: &Case, made: &Made<f32>) -> Made<f32> {
    let config = case.node_config().continuing(&made.controls);
    app.node::<f32>(made.slot, config).expect("a node")
}

/// Nodes are made and prepared to go on from one that plays, which loses nothing to them.
pub(crate) fn a_node_made_while_another_plays_costs_it_no_block(app: &App, hosting: Hosting) {
    const NODES: usize = 2000;
    let case = Case::new(hosting, word::NOTES);
    let mut first = app.make::<f32>(&case);
    let mut run = NodeRun::new(&mut first.node);
    run.play(BLOCK, &struck(60));
    let done = Arc::new(AtomicBool::new(false));
    let maker = {
        let (done, app, case) = (Arc::clone(&done), app.clone(), case.clone());
        let (slot, controls) = (first.slot, first.controls.clone());
        thread::spawn(move || {
            for _ in 0..NODES {
                let config = case.node_config().continuing(&controls);
                let mut next = app.node::<f32>(slot, config).expect("a node");
                let rig = NodeRig::prepare(&mut next.node, RenderConfig::default());
                drop(rig.expect("prepares"));
            }
            done.store(true, Ordering::SeqCst);
        })
    };
    let (mut blocks, mut silent) = (0_u64, 0_u64);
    while !done.load(Ordering::SeqCst) {
        silent += u64::from(run.play(BLOCK, &[]) != [60.0; BLOCK]);
        blocks += 1;
    }
    maker.join().expect("the nodes are made");
    let lost = first.controls.losses.blocks.get().lost;
    assert_eq!((silent, lost), (0, 0), "of {blocks} blocks");
}

/// The new node has its own groups and bend range. What the old one cannot be gone on from for
/// is ended, and nothing of it is forgotten.
pub(crate) fn a_continuing_node_has_its_own_groups_and_bend_range(app: &App, hosting: Hosting) {
    let mut case = Case::new(hosting, word::NOTES);
    let mut first = app.make::<f32>(&case);
    let mut one = NodeRun::new(&mut first.node);
    let pedal = midi2_ump(first_address(), control_change(64, u32::MAX));
    // A VST 3 plugin gets a pedal only as a parameter it maps, and the test plugin maps none.
    let down = [struck(60)[0], timed(1, pedal)];
    let events = &down[..if hosting.format == Format::Clap { 2 } else { 1 }];
    assert_eq!(one.play(BLOCK, events)[1..], [60.0; BLOCK - 1]);

    case.groups = GroupsSpanned::new(2).expect("two groups");
    let mut second = continued(app, &case, &first);
    let mut two = NodeRun::new(&mut second.node);
    assert_eq!(
        two.play(BLOCK, &[]),
        [0.0; BLOCK],
        "the note of the old groups"
    );
    let on = [timed(0, in_group_2(note_on(62, 0x8000)))];
    assert_eq!(two.play(BLOCK, &on), [62.0; BLOCK]);
    assert_eq!(second.controls.losses.unsupported.get().total(), 0);

    // Fewer groups: the note of the group that is gone ends.
    case.groups = GroupsSpanned::MIN;
    let mut third = continued(app, &case, &second);
    let mut three = NodeRun::new(&mut third.node);
    assert_eq!(
        three.play(BLOCK, &[]),
        [0.0; BLOCK],
        "the note of a group that is gone"
    );
    assert_eq!(three.play(BLOCK, &struck(64)), [64.0; BLOCK]);

    let config = case.node_config().continuing(&third.controls);
    let config = config.with_bend_range(Semitones::new(12.0));
    let mut fourth = app.node::<f32>(third.slot, config).expect("a node");
    let mut four = NodeRun::new(&mut fourth.node);
    assert_eq!(
        four.play(BLOCK, &[]),
        [0.0; BLOCK],
        "the note under the old bend range"
    );

    assert_eq!(fourth.controls.losses.input.get().total(), 0);
    drop((one, two, three, four));
    let saved = app.recorded::<f32>(first.slot);
    assert_eq!(saved.of(Kind::NoteOff).count(), 3);
    if hosting.format == Format::Clap {
        let pedal = saved
            .of(Kind::Midi)
            .map(|record| record.value as u32)
            .filter(|bytes| bytes & 0x00FF_FF00 == 0x00B0_4000)
            .map(|bytes| bytes & 0xFF);
        assert_eq!(pedal.last(), Some(0), "the pedal stays down");
    }
}

/// Once the new node has run, nothing the old one still does reaches what the new one has.
pub(crate) fn a_node_taken_over_from_leaves_the_new_one_its_notes(app: &App, hosting: Hosting) {
    let case = Case::new(hosting, word::NOTES);
    let mut first = app.make::<f32>(&case);
    let mut old = NodeRun::new(&mut first.node);
    old.play(BLOCK, &struck(60));
    let mut second = continued(app, &case, &first);
    let mut new = NodeRun::new(&mut second.node);
    assert_eq!(new.play(BLOCK, &[]), [60.0; BLOCK]);
    // A graph would not run the old one again; whatever does gets a stale gap or the end.
    old.play(BLOCK, &[]);
    let output = tutti_graph_node::OutputFrame::new(
        tutti_units::Frame::new(old.frame),
        tutti_graph_node::Alignment::new(tutti_units::Samples::ZERO),
        tutti_graph_node::Arrival::new(tutti_units::Samples::ZERO),
    );
    old.rig
        .end(tutti_units::Samples::new(BLOCK), output)
        .expect("the block runs");
    assert_eq!(new.play(BLOCK, &[]), [60.0; BLOCK]);
    // The new one still knows of the note, and ends it when it is removed.
    let output = tutti_graph_node::OutputFrame::new(
        tutti_units::Frame::new(new.frame),
        tutti_graph_node::Alignment::new(tutti_units::Samples::ZERO),
        tutti_graph_node::Arrival::new(tutti_units::Samples::ZERO),
    );
    new.rig
        .end(tutti_units::Samples::new(BLOCK), output)
        .expect("the block runs");
    assert_eq!(second.controls.losses.input.get().total(), 0);
    drop((old, new));
    assert_eq!(app.recorded::<f32>(first.slot).of(Kind::NoteOff).count(), 1);
}

/// The first block of a node that takes over moves what there is: it neither allocates nor frees.
pub(crate) fn a_continuing_node_takes_over_without_allocating(app: &App, hosting: Hosting) {
    let mut case = Case::new(hosting, word::NOTES);
    let mut first = app.make::<f32>(&case);
    let mut one = NodeRun::new(&mut first.node);
    one.play(BLOCK, &struck(60));
    let mut second = continued(app, &case, &first);
    let mut two = NodeRun::new(&mut second.node);
    let same = two.counted(BLOCK, &[]).1;
    case.groups = GroupsSpanned::new(2).expect("two groups");
    let mut third = continued(app, &case, &second);
    let mut three = NodeRun::new(&mut third.node);
    let other = three.counted(BLOCK, &[]).1;
    assert_eq!((same, other), (0, 0));
}

fn ramp(frame: u64) -> f32 {
    frame as f32 / 640.0
}

/// A ramp at a control input, in blocks of several lengths and cut into pieces.
pub(crate) fn a_control_ramp_sounds_the_same_however_the_blocks_are_cut(
    app: &App,
    hosting: Hosting,
) {
    const FRAMES: usize = 320;
    let heard = |frames: usize, largest: usize| {
        let mut case = Case::new(hosting, word::LEVEL);
        case.inputs = vec![(GAIN, 0.0)];
        case.max_block = largest;
        let mut made = app.make::<f32>(&case);
        let mut run = NodeRun::new(&mut made.node);
        run.control = Some(ramp);
        let mut heard = Vec::new();
        while heard.len() < FRAMES {
            heard.extend(run.play(frames, &[]));
        }
        heard.truncate(FRAMES);
        // The test plugin records a CLAP modulation and does not apply it.
        let saved = app.recorded::<f32>(made.slot);
        // A modulation is sent again in each block of the graph, which changes nothing.
        let mut modulations: Vec<_> = saved
            .of(Kind::Modulation)
            .map(|record| record.value)
            .collect();
        modulations.dedup();
        (heard, modulations)
    };
    let of_64 = heard(BLOCK, 512);
    assert_eq!(heard(40, 512), of_64, "blocks of 40");
    assert_eq!(heard(BLOCK, 24), of_64, "pieces of 24");
}

/// A node is out of date once the slot's node epoch is another, and the next one fits.
pub(crate) fn a_node_is_out_of_date_once_its_slot_changes(app: &App, hosting: Hosting) {
    let case = Case::new(hosting, word::LEVEL);
    let loaded = app.load::<f32>(&case);
    let saved = app.save::<f32>(loaded);
    let slot = app.load_saved::<f32>(&case, saved);
    let early = app.node::<f32>(slot, case.node_config()).expect("a node");
    let now = || app.node_epoch::<f32>(slot);
    assert_eq!(early.controls.node_epoch(), now(), "as it is made");

    app.install::<f32>(&case, slot);
    assert_ne!(early.controls.node_epoch(), now(), "the first plugin");
    let second = continued(app, &case, &early);
    assert_eq!(second.controls.node_epoch(), now(), "the next node");

    app.restore::<f32>(hosting.format, slot, word::DELAY);
    assert_ne!(second.controls.node_epoch(), now(), "another latency");
    let third = continued(app, &case, &second);
    assert_eq!(third.controls.node_epoch(), now(), "the node after it");
}

/// A CLAP plugin that changes its latency while it plays asks to be restarted. The slot restarts
/// it, which puts the node out of date, and the node after it declares the new latency.
pub(crate) fn a_latency_changed_while_playing_reaches_the_next_node(app: &App, hosting: Hosting) {
    if hosting.format != Format::Clap {
        return;
    }
    let case = Case::new(hosting, word::DELAY);
    let mut first = app.make::<f32>(&case);
    let slot = first.slot;
    let declared = |node: &mut PluginNodeOf<f32>| {
        let rig = NodeRig::prepare(node, RenderConfig::default()).expect("prepares");
        rig.declaration().latency().get().get()
    };
    let before = declared(&mut first.node);
    let mut run = NodeRun::new(&mut first.node);
    let knob = |id: u32, value: f64| {
        let param = first.controls.params.param(ParamId::new(id));
        let value = Normalized::new(value).expect("a value");
        param.expect("a knob").store(value);
    };
    knob(SCRIPT, LATENCY_KNOB);
    run.play(BLOCK, &[]);
    assert_eq!(first.controls.node_epoch(), app.node_epoch::<f32>(slot));
    knob(TONE, 1.0);
    let since = Instant::now();
    while first.controls.node_epoch() == app.node_epoch::<f32>(slot) {
        run.play(BLOCK, &[]);
        app.poll::<f32>(slot, |_, _| true);
        assert!(since.elapsed() < LIMIT, "the slot never restarted it");
        thread::sleep(Duration::from_millis(1));
    }
    let mut second = continued(app, &case, &first);
    assert_eq!(second.controls.node_epoch(), app.node_epoch::<f32>(slot));
    assert_eq!(declared(&mut second.node), before + LATENCY_STEP);
}

/// The first block of a node of a slot that has had no plugin: what it locks was made before.
pub(crate) fn a_node_with_no_plugin_yet_allocates_nothing_in_its_first_block(
    app: &App,
    hosting: Hosting,
) {
    let case = Case::new(hosting, word::NOTES);
    let loaded = app.load::<f32>(&case);
    let saved = app.save::<f32>(loaded);
    let slot = app.load_saved::<f32>(&case, saved);
    let mut early = app.node::<f32>(slot, case.node_config()).expect("a node");
    // A note, so that the node is not skipped.
    let calls = NodeRun::new(&mut early.node).counted(BLOCK, &struck(60)).1;
    assert_eq!(calls, 0);
    assert_eq!(
        early.controls.losses.input.get().total(),
        1,
        "the block ran"
    );
}

/// A node made while the slot knew nothing of the plugin has every control input driven. It is
/// out of date once the plugin is there, and the app makes it again.
pub(crate) fn a_node_made_before_its_plugin_is_made_again_when_it_starts(
    app: &App,
    hosting: Hosting,
) {
    // Only CLAP modulates: a VST 3 parameter is driven either way.
    if hosting.format != Format::Clap {
        return;
    }
    let mut case = Case::new(hosting, word::LEVEL);
    let loaded = app.load::<f32>(&case);
    let saved = app.save::<f32>(loaded);
    let slot = app.load_saved::<f32>(&case, saved);
    case.inputs = vec![(GAIN, 0.5)];
    let early = app.node::<f32>(slot, case.node_config()).expect("a node");
    app.install::<f32>(&case, slot);
    assert_ne!(early.controls.node_epoch(), app.node_epoch::<f32>(slot));
    // A driven knob goes over the plugin's state in what is saved; a modulated one is the
    // plugin's.
    let is_over_the_state = || {
        let saved = app.save::<f32>(slot);
        let gain = saved
            .params
            .iter()
            .find(|param| param.id == ParamId::new(GAIN));
        gain.expect("a gain").is_newer
    };
    assert!(is_over_the_state(), "the early node's knob is driven");
    let mut made = continued(app, &case, &early);
    NodeRun::new(&mut made.node).play(BLOCK, &[]);
    assert!(!is_over_the_state(), "the knob is still driven");
}
