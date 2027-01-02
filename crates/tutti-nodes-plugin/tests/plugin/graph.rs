//! A node replaced under its key in a graph that runs.

use std::thread;
use std::time::Duration;

use tutti_buffers::MaxBlock;
use tutti_events::Timed;
use tutti_graph::{Graph, NodeKey, Port, Renderer, Wire};
use tutti_graph_node::{
    AudioInput, Declaration, EventInput, EventOutput, FixedRate, Io, Node, PrepareContext,
    PrepareError, Processor,
};
use tutti_nodes_contract::midi::{
    control_change, first_address, midi2_ump, note_off, note_on, timed,
};
use tutti_shared_plugin::transcript::Kind;
use tutti_ump::Ump;
use tutti_units::Samples;

use crate::app::{App, Case, Hosting, PluginNodeOf};
use crate::cases::word;

const BLOCK: usize = 64;

/// Sends the events of each list in the block of its place, and nothing after the last.
struct Strikes(Vec<Vec<Timed<Ump>>>);

struct StrikesProcessor {
    blocks: Vec<Vec<Timed<Ump>>>,
    output: EventOutput,
    block: usize,
}

impl Node<f32> for Strikes {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let output = declaration.event_output(FixedRate::new(16).expect("a rate"));
        let processor = StrikesProcessor {
            blocks: self.0.clone(),
            output,
            block: 0,
        };
        Ok((declaration, Box::new(processor)))
    }
}

impl Processor<f32> for StrikesProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        if let Some(events) = self.blocks.get(self.block) {
            let mut writer = io.event_output(self.output);
            for event in events {
                writer
                    .push_at(event.offset, event.value)
                    .expect("room for the event");
            }
            self.block += 1;
        }
    }
}

/// A graph of [`Strikes`] into a plugin node into the speaker.
struct PluginGraph {
    graph: Graph<f32>,
    renderer: Renderer<f32>,
    speaker: Port<AudioInput>,
    strikes: Port<EventOutput>,
    heard: Vec<f32>,
}

const STRIKES: NodeKey = NodeKey::new(1);
const PLUGIN: NodeKey = NodeKey::new(2);
const SPEAKER: NodeKey = NodeKey::new(3);

impl PluginGraph {
    /// The graph, whose source sends a note and puts the sustain pedal down in its first block.
    fn new(node: PluginNodeOf<f32>) -> Self {
        let first = vec![
            timed(0, midi2_ump(first_address(), note_on(60, 0x8000))),
            timed(1, midi2_ump(first_address(), control_change(64, u32::MAX))),
        ];
        Self::with_events(node, vec![first])
    }

    fn with_events(node: PluginNodeOf<f32>, events: Vec<Vec<Timed<Ump>>>) -> Self {
        let parts = Graph::<f32>::builder()
            .max_block(MaxBlock::new(Samples::new(512)).expect("a block"))
            .workers(0)
            .build()
            .expect("a graph");
        let mut graph = parts.graph;
        let declaration = graph
            .add(STRIKES, Strikes(events))
            .map_err(|error| error.to_string())
            .expect("added");
        let (output, _) = declaration.event_outputs().iter().next().expect("events");
        let declaration = graph
            .add(PLUGIN, node)
            .map_err(|error| error.to_string())
            .expect("added");
        let (audio, channels) = declaration.audio_outputs().iter().next().expect("audio");
        let (input, _) = declaration.event_inputs().iter().next().expect("events");
        let speaker = graph.add_output(SPEAKER, *channels).expect("an output");
        let mut graph_run = Self {
            graph,
            renderer: parts.renderer,
            speaker,
            strikes: Port::new(STRIKES, output),
            heard: Vec::new(),
        };
        graph_run.wire(Port::new(PLUGIN, audio), Port::new(PLUGIN, input));
        graph_run
    }

    fn wire(&mut self, audio: Port<tutti_graph_node::AudioOutput>, events: Port<EventInput>) {
        self.graph
            .connect(Wire::audio(audio, self.speaker))
            .expect("a wire");
        self.graph
            .connect(Wire::event(self.strikes, events))
            .expect("a wire");
        self.graph.commit().expect("a commit");
    }

    fn replace(&mut self, node: PluginNodeOf<f32>) {
        self.graph.remove(PLUGIN).expect("removed");
        let declaration = self
            .graph
            .add(PLUGIN, node)
            .map_err(|error| error.to_string())
            .expect("added");
        let (audio, _) = declaration.audio_outputs().iter().next().expect("audio");
        let (input, _) = declaration.event_inputs().iter().next().expect("events");
        self.wire(Port::new(PLUGIN, audio), Port::new(PLUGIN, input));
    }

    /// Renders `blocks` blocks, and returns what the speaker got in them.
    fn render(&mut self, blocks: usize) -> &[f32] {
        let from = self.heard.len();
        let heard = &mut self.heard;
        for _ in 0..blocks {
            self.renderer.render(Samples::new(BLOCK), |_, _, planes| {
                heard.extend_from_slice(planes.plane(0));
            });
        }
        &self.heard[from..]
    }
}

/// What the plugin was given of the note and of the pedal over a replacement: the note-offs, and
/// the values of the pedal as a CLAP plugin gets them.
fn replaced(app: &App, hosting: Hosting, continuing: bool) -> (Vec<f32>, usize, Vec<u32>) {
    let case = Case::new(hosting, word::NOTES);
    let first = app.make::<f32>(&case);
    let mut plugin_graph = PluginGraph::new(first.node);
    // The first block the source sends in reaches the plugin.
    assert_eq!(plugin_graph.render(2)[BLOCK..], [60.0; BLOCK]);
    let mut config = case.node_config();
    if continuing {
        config = config.continuing(&first.controls);
    }
    let next = app.node::<f32>(first.slot, config).expect("a node");
    plugin_graph.replace(next.node);
    let after = plugin_graph.render(4).to_vec();
    drop(plugin_graph);
    let saved = app.recorded::<f32>(first.slot);
    let offs = saved.of(Kind::NoteOff).count();
    let pedal = saved
        .of(Kind::Midi)
        .map(|record| record.value as u32)
        .filter(|bytes| bytes & 0xFFFF00 == 0xB04000)
        .map(|bytes| bytes & 0xFF)
        .collect();
    (after, offs, pedal)
}

pub(crate) fn a_node_replaced_in_a_graph_keeps_notes_and_pedal(app: &App, hosting: Hosting) {
    let (heard, offs, pedal) = replaced(app, hosting, true);
    assert_eq!(heard, [60.0; 4 * BLOCK]);
    assert_eq!(offs, 0);
    // A VST 3 plugin gets a pedal only as a parameter it maps, and the test plugin maps none.
    if hosting.format == tutti_plugin_db::Format::Clap {
        assert_eq!(pedal, [127]);
    }
}

pub(crate) fn a_node_replaced_without_continuing_ends_notes_and_pedal(app: &App, hosting: Hosting) {
    let (heard, offs, pedal) = replaced(app, hosting, false);
    assert_eq!(heard[3 * BLOCK..], [0.0; BLOCK]);
    assert!(offs >= 1, "the note is not ended");
    if hosting.format == tutti_plugin_db::Format::Clap {
        assert_eq!(pedal.last(), Some(&0), "the pedal stays down: {pedal:?}");
    }
}

/// A note off that the slot holds for a late server, and the node replaced before the block it
/// was held for.
pub(crate) fn a_note_off_held_for_a_node_that_was_replaced_does_not_leave_the_note_on(
    app: &App,
    hosting: Hosting,
) {
    // A server that is late is what holds events, and stopping one takes `/proc`.
    if !hosting.in_server || !cfg!(target_os = "linux") {
        return;
    }
    let mut case = Case::new(hosting, word::NOTES);
    case.own_server = true;
    let slot = app.load::<f32>(&case);
    let limit = Duration::from_millis(50);
    let config = case.node_config().with_block_limit(limit);
    let first = app.node::<f32>(slot, config).expect("a node");
    // The note off comes in the fourth block, the second of those the server is late for.
    let on = vec![timed(0, midi2_ump(first_address(), note_on(60, 0x8000)))];
    let off = vec![timed(0, midi2_ump(first_address(), note_off(60)))];
    let mut plugin_graph = PluginGraph::with_events(first.node, vec![on, vec![], vec![], off]);
    assert_eq!(plugin_graph.render(2)[BLOCK..], [60.0; BLOCK]);
    app.signal_server(slot, "-STOP");
    plugin_graph.render(2);
    let config = case.node_config().continuing(&first.controls);
    let next = app.node::<f32>(slot, config).expect("a node");
    plugin_graph.replace(next.node);
    plugin_graph.render(1);
    app.signal_server(slot, "-CONT");
    thread::sleep(Duration::from_millis(100));
    // The old node is dropped by now at the latest.
    plugin_graph.graph.commit().expect("a commit");
    plugin_graph.render(10);
    assert_eq!(plugin_graph.render(4), [0.0; 4 * BLOCK]);
}
