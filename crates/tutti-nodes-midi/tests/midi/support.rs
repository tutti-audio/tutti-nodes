//! The packets of the tests, and a graph that plays them through nodes and copies out what comes.

use tutti_buffers::MaxBlock;
use tutti_graph::{
    Declaration, Graph, Io, Node, NodeKey, Port, PrepareContext, PrepareError, Processor, Renderer,
    Wire,
};
use tutti_graph_node::{EventOutput, FixedRate};
use tutti_nodes_contract::midi::note_number;
use tutti_nodes_inlet::{EventInlet, EventInletWriter};
use tutti_nodes_tap::{EventTap, EventTapReader, Pull, TapItem};
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_ump::midi1::{MidiChannel, U7, channel_voice};
use tutti_ump::midi2::{ChannelVoice, Velocity};
use tutti_ump::{Address, Group, Message, Ump};
use tutti_units::{Frame, Samples};

/// The largest block of the graphs.
pub(crate) const BLOCK: usize = 512;

pub(crate) fn channel(number: u8) -> Address {
    Address {
        group: Group::MIN,
        channel: MidiChannel::new(number).unwrap(),
    }
}

/// A MIDI 1.0 message on `channel` of the first Group.
pub(crate) fn one(channel_number: u8, voice: channel_voice::Message) -> Ump {
    Message::midi1(channel(channel_number), voice).into()
}

/// A MIDI 2.0 message on `channel` of the first Group.
pub(crate) fn two(channel_number: u8, voice: ChannelVoice) -> Ump {
    Message::Midi2ChannelVoice(channel(channel_number), voice).into()
}

pub(crate) fn seven(value: u8) -> U7 {
    U7::new(value).unwrap()
}

/// A MIDI 1.0 Note On of `key` on the first channel.
pub(crate) fn on(key: u8, velocity: u8) -> Ump {
    one(
        0,
        channel_voice::Message::note_on(note_number(key), seven(velocity)),
    )
}

/// A MIDI 1.0 Note Off of `key` on the first channel.
pub(crate) fn off(key: u8) -> Ump {
    one(
        0,
        channel_voice::Message::note_off(note_number(key), seven(64)),
    )
}

/// A MIDI 1.0 Control Change on the first channel.
pub(crate) fn cc(controller: u8, value: u8) -> Ump {
    one(
        0,
        channel_voice::Message::ControlChange {
            controller: ControllerNumber::new(controller).unwrap(),
            value: seven(value),
        },
    )
}

/// A MIDI 2.0 Note On of `key` on the first channel.
pub(crate) fn on2(key: u8, velocity: u16) -> Ump {
    two(
        0,
        ChannelVoice::note_on(note_number(key), Velocity::new(velocity)),
    )
}

/// An event inlet, `nodes` one after the other, and an event tap.
pub(crate) struct Chain {
    renderer: Renderer<f32>,
    writer: EventInletWriter,
    reader: EventTapReader,
    /// The frames rendered so far.
    frames: u64,
    /// The graph lives as long as its renderer is used.
    _graph: Graph<f32>,
}

impl Chain {
    /// The chain over `nodes`, whose inlet keeps `capacity` events: it declares twice that as its
    /// rate.
    pub(crate) fn new(nodes: Vec<Box<dyn Node<f32>>>, capacity: usize) -> Self {
        let (inlet, writer) = EventInlet::new(capacity);
        Self::from_source(Box::new(inlet), writer, nodes)
    }

    /// The chain over `nodes`, fed by a source that gives `events` in the first block and declares
    /// that many as its rate. [`send`](Self::send) reaches nothing in it.
    pub(crate) fn sending(nodes: Vec<Box<dyn Node<f32>>>, events: Vec<(usize, Ump)>) -> Self {
        let (_, writer) = EventInlet::new(1);
        Self::from_source(Box::new(Sender(events)), writer, nodes)
    }

    fn from_source(
        source: Box<dyn Node<f32>>,
        writer: EventInletWriter,
        nodes: Vec<Box<dyn Node<f32>>>,
    ) -> Self {
        let parts = Graph::<f32>::builder()
            .max_block(MaxBlock::new(Samples::new(BLOCK)).unwrap())
            .workers(0)
            .build()
            .expect("a graph");
        let (mut graph, renderer) = (parts.graph, parts.renderer);
        let (tap, reader) = EventTap::<f32>::new(4096);
        let mut all = vec![source];
        all.extend(nodes);
        all.push(Box::new(tap));
        let mut from = None;
        for (key, node) in (1..).zip(all) {
            let key = NodeKey::new(key);
            let declaration = graph.add(key, node).expect("a node");
            // A node with no event input starts its own stream.
            if let Some((source, output)) = from
                && declaration.event_inputs().len() == 1
            {
                let [input] = declaration.event_inputs().indices().expect("one input");
                graph
                    .connect(Wire::event(
                        Port::new(source, output),
                        Port::new(key, input),
                    ))
                    .expect("an event wire");
            }
            if declaration.event_outputs().len() == 1 {
                let [output] = declaration.event_outputs().indices().expect("one output");
                from = Some((key, output));
            }
        }
        graph.commit().expect("a plan");
        Self {
            renderer,
            writer,
            reader,
            frames: 0,
            _graph: graph,
        }
    }

    /// Sends `event` at output frame `frame`, which is not yet rendered.
    pub(crate) fn send(&mut self, frame: u64, event: Ump) {
        assert!(frame >= self.frames, "frame {frame} is rendered");
        self.writer
            .push(Frame::new(frame), event)
            .expect("the inlet has room");
    }

    /// Renders `blocks` blocks and returns what came out of the last node.
    pub(crate) fn render(&mut self, blocks: usize) -> Vec<(u64, Ump)> {
        self.render_with(blocks, |_| {})
    }

    /// [`render`](Self::render), calling `before` ahead of each block with its first frame.
    pub(crate) fn render_with(
        &mut self,
        blocks: usize,
        mut before: impl FnMut(Frame),
    ) -> Vec<(u64, Ump)> {
        for _ in 0..blocks {
            before(Frame::new(self.frames));
            self.renderer.render(Samples::new(BLOCK), |_, _, _| {});
            self.frames += BLOCK as u64;
        }
        let mut heard = Vec::new();
        while let Pull::Ready(item) = self.reader.pull() {
            if let TapItem::Event(event) = item {
                heard.push((event.frame.get(), event.event));
            }
        }
        assert_eq!(self.reader.losses().total(), 0);
        heard
    }
}

/// Gives its events in the first block of the graph.
struct Sender(Vec<(usize, Ump)>);

struct SenderProcessor {
    events: Vec<(usize, Ump)>,
    out: EventOutput,
}

impl Node<f32> for Sender {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let rate = u32::try_from(self.0.len()).ok().and_then(FixedRate::new);
        let out = ports.event_output(rate.ok_or_else(|| PrepareError::failed("no rate"))?);
        let events = self.0.clone();
        Ok((ports, Box::new(SenderProcessor { events, out })))
    }
}

impl Processor<f32> for SenderProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        if io.output_frame().get() == 0 {
            let mut out = io.event_output(self.out);
            for &(at, event) in &self.events {
                out.push_at(Samples::new(at), event)
                    .expect("it fits the port");
            }
        }
    }
}
