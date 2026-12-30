//! The node of this crate in the table of nodes (N111): the checks every node passes.
//!
//! The table of `tutti-nodes-contract` runs on libtest's threads and this node is made on the main one, so its entry
//! is here. `docs/check-nodes.sh` reads the `node:` line.

use libtest_mimic::Trial;
use tutti_buffers::Float;
use tutti_graph_contract::{
    Instance, LatencyBy, Shape, events_stay_within_the_declared_rate, f32_agrees_with_f64,
    first_call_equals_silence_before, idle_is_honest, latency_is_as_declared,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, process_does_not_allocate,
    sound_between_silences, writes_every_output_sample,
};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{AudioSink, Declaration, Node, RenderConfig};
use tutti_nodes_contract::midi::{first_address, midi2_ump, note_off, note_on, timed};

use tutti_nodes_plugin::tutti_plugin::Format;

use crate::app::{App, Hosting};
use crate::cases::{case, trial, word};

/// A node, the plugin's script and the latency it has with it.
struct Entry {
    name: &'static str,
    word: u32,
    latency: usize,
}

macro_rules! entry {
    (node: $node:ident, name: $name:expr, word: $word:expr, latency: $latency:expr $(,)?) => {{
        // The name is a node of the crate: an entry for one that is gone does not build.
        let _: core::marker::PhantomData<tutti_nodes_plugin::$node>;
        Entry {
            name: $name,
            word: $word,
            latency: $latency,
        }
    }};
}

pub(crate) fn trials(app: &App) -> Vec<Trial> {
    let entries = [
        entry! {
            node: PluginNode,
            name: "half",
            word: word::HALVE,
            latency: 0,
        },
        // The latency the test plugin reports, and delays by.
        entry! {
            node: PluginNode,
            name: "delay",
            word: word::DELAY,
            latency: 137,
        },
    ];
    let mut trials = Vec::new();
    for hosting in Hosting::all() {
        for Entry {
            name,
            word,
            latency,
        } in &entries
        {
            let (word, latency) = (*word, *latency);
            trials.push(trial(
                app,
                hosting,
                &format!("{name}_f32"),
                move |app, hosting| {
                    checks::<f32>(app, hosting, word, latency);
                },
            ));
            // An Audio Unit takes `f32` alone.
            if hosting.format == Format::Au {
                continue;
            }
            trials.push(trial(
                app,
                hosting,
                &format!("{name}_f64"),
                move |app, hosting| {
                    checks::<f64>(app, hosting, word, latency);
                },
            ));
            trials.push(trial(
                app,
                hosting,
                &format!("{name}_widths"),
                move |app, hosting| {
                    widths(app, hosting, word);
                },
            ));
        }
        // Each block writes the test plugin's list of events.
        trials.push(trial(app, hosting, "emit_rate", |app, hosting| {
            let make = || instance_with_events(app, hosting);
            let (config, shape) = (RenderConfig::default(), shape(app, hosting, word::EMIT));
            events_stay_within_the_declared_rate(make, shape, config).unwrap();
            process_does_not_allocate(make, shape, config).unwrap();
        }));
    }
    trials
}

/// An instance whose plugin writes events in each block.
fn instance_with_events(app: &App, hosting: Hosting) -> Instance<f32> {
    let made = app.make::<f32>(&case(hosting, word::EMIT));
    Instance::new(made.node).with_events(
        0,
        [timed(0, midi2_ump(first_address(), note_on(60, 0x8000)))],
    )
}

/// An instance with a note at the start of the script and one past the frame a check starts at, which neither script of
/// the plugin sounds.
fn instance<F: Float>(app: &App, hosting: Hosting, word: u32) -> Instance<F> {
    let made = app.make::<F>(&case(hosting, word));
    let note = |message| midi2_ump(first_address(), message);
    Instance::new(made.node)
        .with_events(
            0,
            [0, 1100].into_iter().flat_map(|frame| {
                [
                    timed(frame, note(note_on(60, 0x8000))),
                    timed(frame + 5, note(note_off(60))),
                ]
            }),
        )
        .with_quiet_event_outputs()
}

fn shape(app: &App, hosting: Hosting, word: u32) -> Shape {
    let signals = app.make::<f32>(&case(hosting, word)).audio_inputs;
    Shape::new(signals, 0)
}

/// What `node` declares, prepared for `config`.
fn declared<F: Float>(mut node: Box<dyn Node<F>>, config: RenderConfig) -> Declaration {
    let rig = NodeRig::<F>::prepare(&mut node, config).expect("the node prepares");
    rig.declaration().clone()
}

fn checks<F: Float>(app: &App, hosting: Hosting, word: u32, latency: usize) {
    let (config, shape) = (RenderConfig::default(), shape(app, hosting, word));
    let make = || instance::<F>(app, hosting, word);
    let declared = declared(Box::new(app.make::<F>(&case(hosting, word)).node), config);
    assert_eq!(
        declared.latency().get().get(),
        latency,
        "the declared latency"
    );
    // As the table of nodes checks each row: the main input is the first signal.
    let first = declared.audio_inputs().iter().next();
    assert_eq!(
        declared.main_audio_input(),
        first
            .filter(|_| shape.signals > 0)
            .map(|(port, _)| AudioSink::Input(port)),
        "the main audio input"
    );
    // The input of a knob is a control input, which no graph wires a signal into unasked.
    let mut with_knob = case(hosting, word);
    let gain = hosting.param(crate::cases::GAIN);
    with_knob.inputs = vec![(crate::cases::GAIN, 0.5)];
    let made = app.make::<F>(&with_knob);
    let knob = made.control_inputs[0];
    assert!(app.find(made.plugin, gain).is_some());
    let declared = self::declared(Box::new(made.node), config);
    assert!(declared.is_control_input(knob));
    assert_ne!(declared.main_audio_input(), Some(AudioSink::Input(knob)));
    latency_is_as_declared(make, shape, config, LatencyBy::Onset).unwrap();
    writes_every_output_sample(make, shape, config).unwrap();
    non_finite_input_does_not_latch(make, shape, config).unwrap();
    output_does_not_depend_on_the_cut(make, shape, config).unwrap();
    first_call_equals_silence_before(make, shape, config, tutti_units::Frame::new(1000)).unwrap();
    process_does_not_allocate(make, shape, config).unwrap();
    // The silences are longer than the tail the test plugin reports, 8191 frames.
    let script = sound_between_silences(config.max_block().get(), 20);
    let idle = idle_is_honest(make, shape, config, &script).unwrap();
    // The test plugin says nothing in CLAP of when it is done.
    assert_eq!(idle.skipped > 0, hosting.format != Format::Clap, "{idle:?}");
}

fn widths(app: &App, hosting: Hosting, word: u32) {
    let shape = shape(app, hosting, word);
    f32_agrees_with_f64(
        || instance::<f32>(app, hosting, word),
        || instance::<f64>(app, hosting, word),
        shape,
        RenderConfig::default(),
        None,
        // The noise, below 0.5, is rounded to `f32`; a half and a delay are exact.
        f64::from(f32::EPSILON) / 4.0,
    )
    .unwrap();
}
