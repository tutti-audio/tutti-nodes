//! One plugin and more than one node: a node replaced, two nodes, and two graphs.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use libtest_mimic::Trial;
use tutti_events::Timed;
use tutti_graph_node::{
    AudioInput, Declaration, EventInput, EventOutput, FixedRate, Io, Node, PrepareContext,
    PrepareError, Processor, RenderConfig, RenderMode,
};
use tutti_nodes_contract::midi::{first_address, midi2_ump, note_off, note_on};
use tutti_nodes_plugin::PluginEvent;
use tutti_nodes_plugin::tutti_graph::{ChannelMap, Graph, NodeKey, Port, Renderer, Wire};
use tutti_nodes_plugin::tutti_plugin::Format;
use tutti_rt_lock::Mutex;
use tutti_ump::midi2::ChannelVoice;
use tutti_ump::{Message, Ump};
use tutti_units::Samples;

use crate::app::{App, Case, Hosting, PluginNodeOf};
use crate::cases::{case, trial, word};

const BLOCK: usize = 64;

type Run = fn(&App, Hosting);

pub(crate) fn trials(app: &App) -> Vec<Trial> {
    let mut trials = Vec::new();
    for hosting in Hosting::all() {
        let tests: [(&str, Run); 8] = [
            (
                "a_note_sent_with_a_replacement_is_heard",
                a_note_sent_with_a_replacement_is_heard,
            ),
            (
                "a_replaced_node_is_rendered_no_more",
                a_replaced_node_is_rendered_no_more,
            ),
            (
                "a_node_beside_another_is_told_of",
                a_node_beside_another_is_told_of,
            ),
            ("a_held_note_goes_on", a_held_note_goes_on),
            ("the_plugins_own_note_goes_on", the_plugins_own_note_goes_on),
            ("the_node_made_last_sounds", the_node_made_last_sounds),
            (
                "a_second_graph_takes_the_plugin",
                a_second_graph_takes_the_plugin,
            ),
            (
                "two_graphs_on_two_threads_leave_one_sounding",
                two_graphs_on_two_threads_leave_one_sounding,
            ),
        ];
        for (name, run) in tests {
            // An Audio Unit of the test plugin plays no notes of its own.
            if hosting.format == Format::Au && name == "the_plugins_own_note_goes_on" {
                continue;
            }
            trials.push(trial(app, hosting, &format!("replaced_{name}"), run));
        }
    }
    trials
}

/// Sends on what is put into its queue, at the start of the next block.
struct Source(Arc<Mutex<Vec<Ump>>>);

/// Keeps every event it gets.
struct Sink(Arc<Mutex<Vec<Ump>>>);

struct SourceBlock(Arc<Mutex<Vec<Ump>>>, EventOutput);

struct SinkBlock(Arc<Mutex<Vec<Ump>>>, EventInput);

impl Node<f32> for Source {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let output = ports.event_output(FixedRate::new(64).expect("a rate"));
        Ok((ports, Box::new(SourceBlock(Arc::clone(&self.0), output))))
    }
}

impl Processor<f32> for SourceBlock {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        if let Some(mut queued) = self.0.try_lock() {
            let mut events = io.event_output(self.1);
            for message in queued.drain(..) {
                events.push_at(Samples::ZERO, message).expect("room");
            }
        }
    }
}

impl Node<f32> for Sink {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let input = ports.event_input();
        Ok((ports, Box::new(SinkBlock(Arc::clone(&self.0), input))))
    }
}

impl Processor<f32> for SinkBlock {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        // Never taken: the test reads between blocks.
        let Some(mut kept) = self.0.try_lock() else {
            return;
        };
        for event in io.event_input(self.1).iter() {
            let event: Timed<&Ump> = event;
            kept.push(*event.value);
        }
    }
}

const SOURCE: NodeKey = NodeKey::new(1);
const PLUGIN: NodeKey = NodeKey::new(2);
const OUT: NodeKey = NodeKey::new(3);
const SINK: NodeKey = NodeKey::new(4);
const SECOND: NodeKey = NodeKey::new(5);
const SECOND_OUT: NodeKey = NodeKey::new(6);
const MOVED: NodeKey = NodeKey::new(7);

/// A graph with a source of notes, a node of a plugin, an output and what hears the plugin's notes.
struct Song {
    graph: Graph<f32>,
    renderer: Renderer<f32>,
    notes: Arc<Mutex<Vec<Ump>>>,
    heard: Arc<Mutex<Vec<Ump>>>,
    /// The source's event output and the sink's event input.
    source: Port<EventOutput>,
    sink: Port<EventInput>,
    /// The inputs of the two outputs, once added.
    speakers: [Option<Port<AudioInput>>; 2],
}

impl Song {
    fn new(node: PluginNodeOf<f32>) -> Self {
        let parts = Graph::<f32>::builder().workers(0).build().expect("a graph");
        let mut graph = parts.graph;
        let (notes, heard) = (Arc::default(), Arc::<Mutex<Vec<Ump>>>::default());
        heard.lock().reserve(4096);
        let source = graph
            .add(SOURCE, Source(Arc::clone(&notes)))
            .expect("added");
        let [source] = source.event_outputs().indices().expect("one output");
        let sink = graph.add(SINK, Sink(Arc::clone(&heard))).expect("added");
        let [sink] = sink.event_inputs().indices().expect("one input");
        let mut song = Self {
            graph,
            renderer: parts.renderer,
            notes,
            heard,
            source: Port::new(SOURCE, source),
            sink: Port::new(SINK, sink),
            speakers: [None, None],
        };
        song.add(PLUGIN, OUT, node);
        song.graph.commit().expect("committed");
        song
    }

    /// Adds `node` under `key`, wired to the output `out`, and its notes to what hears them.
    fn add(&mut self, key: NodeKey, out: NodeKey, node: PluginNodeOf<f32>) {
        let declaration = self.graph.add(key, node).expect("added");
        let at = usize::from(out != OUT);
        let speaker = *self.speakers[at].get_or_insert_with(|| {
            self.graph
                .add_output(out, ChannelMap::STEREO)
                .expect("an output")
        });
        let [audio] = declaration.audio_outputs().indices().expect("one output");
        self.graph
            .connect(Wire::audio(Port::new(key, audio), speaker))
            .expect("wired");
        if let Ok([input]) = declaration.event_inputs().indices::<1>() {
            let wire = Wire::event(self.source, Port::new(key, input));
            self.graph.connect(wire).expect("wired");
        }
        if let Ok([output]) = declaration.event_outputs().indices::<1>() {
            let wire = Wire::event(Port::new(key, output), self.sink);
            self.graph.connect(wire).expect("wired");
        }
    }

    /// Renders a block, and returns the first channel of each output.
    fn play(&mut self) -> (Vec<f32>, Vec<f32>) {
        let (mut first, mut second) = (Vec::new(), Vec::new());
        self.renderer.render(Samples::new(BLOCK), |_, key, planes| {
            let plane = planes.plane(0).to_vec();
            if key == OUT {
                first = plane;
            } else {
                second = plane;
            }
        });
        (first, second)
    }

    fn send(&self, message: ChannelVoice) {
        self.notes.lock().push(midi2_ump(first_address(), message));
    }

    /// The note-ons and note-offs heard since the last call.
    fn heard(&self) -> Vec<(bool, u8)> {
        let read = |message: Ump| match message.decode() {
            Ok(Message::Midi2ChannelVoice(_, ChannelVoice::NoteOn { note, .. })) => {
                Some((true, note.get()))
            }
            Ok(Message::Midi2ChannelVoice(_, ChannelVoice::NoteOff { note, .. })) => {
                Some((false, note.get()))
            }
            _ => None,
        };
        let mut heard = self.heard.lock();
        let notes = heard.iter().copied().filter_map(read).collect();
        heard.clear();
        notes
    }
}

fn node(app: &App, plugin: usize, case: &Case) -> PluginNodeOf<f32> {
    app.node::<f32>(plugin, case.node_config())
        .expect("a node")
        .0
}

fn loaded(app: &App, hosting: Hosting, word: u32) -> (usize, Case) {
    let case = case(hosting, word);
    (app.load::<f32>(&case), case)
}

/// Every frame of each block, those around the change included.
fn play_blocks(song: &mut Song, blocks: usize, want: f32) {
    for block in 0..blocks {
        assert_eq!(song.play().0, [want; BLOCK], "block {block}");
    }
}

fn a_held_note_goes_on(app: &App, hosting: Hosting) {
    let (plugin, mut case) = loaded(app, hosting, word::NOTES);
    let mut song = Song::new(node(app, plugin, &case));
    song.send(note_on(60, 0x8000));
    play_blocks(&mut song, 3, 60.0);
    // Other ports and another setting: a knob gets an input.
    case.inputs = vec![(0, 0.5)];
    song.graph.remove(PLUGIN).expect("removed");
    song.add(PLUGIN, OUT, node(app, plugin, &case));
    song.graph.commit().expect("committed");
    play_blocks(&mut song, 4, 60.0);
    song.send(note_off(60));
    play_blocks(&mut song, 2, 0.0);
}

fn the_plugins_own_note_goes_on(app: &App, hosting: Hosting) {
    let (plugin, case) = loaded(app, hosting, word::ECHO);
    let mut song = Song::new(node(app, plugin, &case));
    song.send(note_on(60, 0x8000));
    song.play();
    song.play();
    assert_eq!(song.heard(), [(true, 72)]);
    song.graph.remove(PLUGIN).expect("removed");
    song.add(PLUGIN, OUT, node(app, plugin, &case));
    song.graph.commit().expect("committed");
    for _ in 0..4 {
        song.play();
    }
    assert_eq!(
        song.heard(),
        [],
        "the note is neither ended nor struck again"
    );
    song.send(note_off(60));
    song.play();
    song.play();
    assert_eq!(song.heard(), [(false, 72)]);
}

/// Replaced under its key or moved to another in one commit, and sent a note before a block is
/// rendered: with no note held and with one. The note goes to the plugin in the block in which
/// the new node first plays, the second after the commit.
fn a_note_sent_with_a_replacement_is_heard(app: &App, hosting: Hosting) {
    for (key, is_holding) in [(PLUGIN, false), (MOVED, false), (MOVED, true)] {
        let (plugin, case) = loaded(app, hosting, word::NOTES);
        let mut song = Song::new(node(app, plugin, &case));
        if is_holding {
            song.send(note_on(50, 0x8000));
        }
        song.play();
        song.play();
        song.graph.remove(PLUGIN).expect("removed");
        song.add(key, OUT, node(app, plugin, &case));
        song.graph.commit().expect("committed");
        song.send(note_on(60, 0x8000));
        // The last block of the node that is removed.
        song.play();
        play_blocks(&mut song, 3, 60.0);
        app.drop_plugin(plugin);
    }
}

/// Under its key and under another, while another thread renders: the replaced one is never
/// found beside the new one.
fn a_replaced_node_is_rendered_no_more(app: &App, hosting: Hosting) {
    let (plugin, case) = loaded(app, hosting, word::LEVEL);
    let mut song = Song::new(node(app, plugin, &case));
    let losses = app.losses(plugin);
    let mut renderer = song.renderer;
    let nodes: Vec<_> = (0..20).map(|_| node(app, plugin, &case)).collect();
    let is_done = AtomicBool::new(false);
    let graph = &mut song.graph;
    thread::scope(|threads| {
        threads.spawn(|| {
            while !is_done.load(Ordering::Acquire) {
                renderer.render(Samples::new(BLOCK), |_, _, _| {});
            }
        });
        let mut key = PLUGIN;
        let speaker = song.speakers[0].expect("an output");
        for (turn, node) in nodes.into_iter().enumerate() {
            let next = match turn % 3 {
                0 => NodeKey::new(100 + turn as u64),
                _ => key,
            };
            graph.remove(key).expect("removed");
            let declaration = graph.add(next, node).expect("added");
            let [audio] = declaration.audio_outputs().indices().expect("one output");
            graph
                .connect(Wire::audio(Port::new(next, audio), speaker))
                .expect("wired");
            graph.commit().expect("committed");
            key = next;
            thread::sleep(Duration::from_millis(1));
        }
        is_done.store(true, Ordering::Release);
    });
    assert_eq!(losses.silenced_blocks.get().total(), 0);
}

fn a_node_beside_another_is_told_of(app: &App, hosting: Hosting) {
    let (plugin, case) = loaded(app, hosting, word::LEVEL);
    let first = node(app, plugin, &case);
    let second = node(app, plugin, &case);
    let mut song = Song::new(first);
    song.play();
    song.add(SECOND, SECOND_OUT, second);
    song.graph.commit().expect("committed");
    for _ in 0..3 {
        song.play();
    }
    let losses = app.losses(plugin);
    assert_eq!(losses.silenced_blocks.get().total(), 3);
    let event = app.wait_for(plugin, |event| {
        matches!(event, PluginEvent::NodeSilenced { .. })
    });
    let key = match event {
        PluginEvent::NodeSilenced { key } => key,
        other => panic!("{other:?}"),
    };
    assert_eq!(key, Some(PLUGIN));
    // Told once, however many blocks it is silent.
    for _ in 0..3 {
        song.play();
    }
    std::thread::sleep(Duration::from_millis(100));
    let again = app.events(plugin);
    let again = again
        .iter()
        .filter(|event| matches!(event, PluginEvent::NodeSilenced { .. }));
    assert_eq!(again.count(), 0);
}

fn the_node_made_last_sounds(app: &App, hosting: Hosting) {
    let (plugin, case) = loaded(app, hosting, word::LEVEL);
    let first = node(app, plugin, &case);
    let second = node(app, plugin, &case);
    let mut song = Song::new(first);
    assert_eq!(song.play().0, [-6.0; BLOCK]);
    song.add(SECOND, SECOND_OUT, second);
    song.graph.commit().expect("committed");
    for _ in 0..3 {
        let (old, new) = song.play();
        assert_eq!((old, new), (vec![0.0; BLOCK], vec![-6.0; BLOCK]));
    }
    // With it gone, the one that is left plays.
    song.graph.remove(SECOND).expect("removed");
    song.graph.commit().expect("committed");
    song.play();
    assert_eq!(song.play().0, [-6.0; BLOCK]);
}

fn a_second_graph_takes_the_plugin(app: &App, hosting: Hosting) {
    let (plugin, case) = loaded(app, hosting, word::EMIT);
    let mut first = Song::new(node(app, plugin, &case));
    first.play();
    first.play();
    let struck = |notes: &[(bool, u8)], on: bool| notes.iter().filter(|note| note.0 == on).count();
    let before = first.heard();
    let mut second = Song::new(node(app, plugin, &case));
    second.play();
    second.play();
    assert!(struck(&second.heard(), true) > 0, "the new one plays");
    first.play();
    first.play();
    let after = first.heard();
    let notes: Vec<_> = before.into_iter().chain(after).collect();
    assert!(struck(&notes, true) > 0, "{notes:?}");
    assert_eq!(struck(&notes, true), struck(&notes, false), "{notes:?}");
    first.play();
    assert_eq!(first.heard(), [], "and is silent from then on");
    // An offline graph, the likely mistake, is refused, and the live one plays on.
    let config = RenderConfig::default();
    let offline = RenderConfig::new(
        config.sample_rate(),
        config.max_block(),
        RenderMode::Offline,
    );
    let parts = Graph::<f32>::builder()
        .workers(0)
        .mode(offline.mode())
        .build()
        .expect("a graph");
    let mut graph = parts.graph;
    let error = graph
        .add(PLUGIN, node(app, plugin, &case))
        .expect_err("refused");
    let why = std::iter::successors(Some(&error as &dyn std::error::Error), |e| e.source());
    let why: Vec<_> = why.map(ToString::to_string).collect();
    assert!(why.iter().any(|why| why.contains("offline")), "{why:?}");
    second.play();
    assert!(struck(&second.heard(), true) > 0);
}

fn two_graphs_on_two_threads_leave_one_sounding(app: &App, hosting: Hosting) {
    let (plugin, case) = loaded(app, hosting, word::LEVEL);
    let mut first = Song::new(node(app, plugin, &case));
    first.play();
    let second_node = node(app, plugin, &case);
    let mut second = thread::scope(|threads| {
        let older = threads.spawn(|| {
            for _ in 0..500 {
                let heard = first.play().0;
                assert!(heard == [-6.0; BLOCK] || heard == [0.0; BLOCK]);
            }
        });
        let mut second = Song::new(second_node);
        for _ in 0..500 {
            second.play();
        }
        older.join().expect("the older graph renders");
        second
    });
    for _ in 0..3 {
        assert_eq!(second.play().0, [-6.0; BLOCK]);
        assert_eq!(first.play().0, [0.0; BLOCK]);
    }
}
