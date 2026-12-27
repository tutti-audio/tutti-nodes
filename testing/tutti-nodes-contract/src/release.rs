//! What a node with an event output gives when a wire out of it is removed and when the node is.

use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

use tutti_buffers::MaxBlock;
use tutti_graph::{Graph, NodeKey, Port, Renderer, Wire};
use tutti_graph_node::{
    Declaration, EventInput, EventOutput, FixedRate, Io, Node, PrepareContext, PrepareError,
    Processor,
};
use tutti_ump::midi1::U7;
use tutti_ump::midi1::system::{Common, Message as System, RealTime};
use tutti_ump::{Address, Form, Group, Message, Ump, sysex7};
use tutti_units::Samples;
use tutti_universal_sysex::sample_dump::{self, Handshake, HandshakeFlag};
use tutti_universal_sysex::universal::NonRealTime;
use tutti_universal_sysex::{Addressed, Recipient, Universal};

/// The frames of a block of the graph.
pub const RELEASE_BLOCK: usize = 512;

/// The events a port of the graph keeps in a test.
const EVENTS: usize = 4_096;

/// What a node released.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Released {
    /// The notes sounding on the removed wire, each of which got one Note Off.
    pub over_the_wire: usize,
    /// The notes sounding when the node was removed, each of which got one Note Off.
    pub at_the_end: usize,
    /// What was released that is no Note Off, over the removed wire and then at the end.
    pub others: [Vec<Ump>; 2],
}

/// Runs the node `make` builds, fed `input` (each event at its frame of the graph's outputs), with
/// its event output wired to two readers, and after `blocks` blocks removes one wire and then,
/// two blocks on, the node. Asserts that:
///
/// - the removed wire gets, after the block's own events, one Note Off for each note sounding over
///   it, and nothing from then on;
/// - the wire that is kept gets what it gets when no wire is removed;
/// - the removed node gives one Note Off for each note it has sounding, and no Note On, and
///   nothing from then on.
///
/// # Panics
///
/// When one of those is not so, when no note sounds at either removal, or when the node has not one
/// event output and at most one event input.
#[must_use]
pub fn releases_what_it_sounds(
    make: impl Fn() -> Box<dyn Node<f32>>,
    input: &[(u64, Ump)],
    blocks: usize,
) -> Released {
    let mut edited = Rig::new(make(), input);
    let mut reference = Rig::new(make(), input);
    let mut heard = [Vec::new(), Vec::new()];
    for _ in 0..blocks {
        let [a, b] = edited.render();
        assert_eq!([&a, &b], reference.render().each_ref(), "before the edits");
        heard[0].extend(a);
        heard[1].extend(b);
    }

    edited.disconnect_first();
    let [a, b] = edited.render();
    let [_, kept] = reference.render();
    assert_eq!(
        b, kept,
        "the kept wire in the block the other one was removed"
    );
    assert!(
        a.len() >= kept.len() && a[..kept.len()] == kept[..],
        "the removed wire lost the block's own events: {a:?} against {kept:?}"
    );
    heard[1].extend(b);
    let over_the_wire = sounding(&heard[1]);
    let (offs, others_of_the_wire) = split(&a[kept.len()..]);
    assert!(!over_the_wire.is_empty(), "no note sounds over the wire");
    assert_eq!(offs, over_the_wire, "the Note Offs over the removed wire");

    let [a, b] = edited.render();
    let [_, kept] = reference.render();
    assert_eq!((a, &b), (Vec::new(), &kept), "a block after the wire went");
    heard[1].extend(b);

    let at_the_end = sounding(&heard[1]);
    edited.remove_the_node();
    let [a, b] = edited.render();
    let (offs, others_of_the_end) = split(&b);
    assert_eq!(a, Vec::new(), "the removed wire at the end");
    assert!(!at_the_end.is_empty(), "no note sounds at the end");
    assert_eq!(offs, at_the_end, "the Note Offs of the final call");
    assert_eq!(
        edited.render(),
        [Vec::new(), Vec::new()],
        "after the node went"
    );

    Released {
        over_the_wire: over_the_wire.len(),
        at_the_end: at_the_end.len(),
        others: [others_of_the_wire, others_of_the_end],
    }
}

/// Runs the clock node `make` builds, with its event output wired to two readers, and after
/// `blocks` blocks removes one wire and then, two blocks on, the node. Asserts that each removal
/// gives, after the block's own messages, one Stop on the wire that goes, and nothing from then
/// on, and that the wire that is kept gets what it gets when no wire is removed.
///
/// # Panics
///
/// When one of those is not so, when the node has not told its receivers to play before either
/// removal, or when it has not one event output.
pub fn stops_what_it_started(make: impl Fn() -> Box<dyn Node<f32>>, blocks: usize) {
    gives_one_last_message(make, blocks, stop(), rolling);
}

/// Runs the time code node `make` builds as [`stops_what_it_started`] runs a clock. Asserts that
/// each removal gives, after the block's own messages, one NAK to all devices on the wire that
/// goes, `F0 7E 7F 7E 00 F7` (MIDI 1.0 Detailed Specification 4.2.1 p.36), and nothing from then
/// on, and that the wire that is kept gets what it gets when no wire is removed.
///
/// # Panics
///
/// When one of those is not so, when no Quarter Frame has gone before either removal, or when the
/// node has not one event output.
pub fn naks_the_time_it_sent(make: impl Fn() -> Box<dyn Node<f32>>, blocks: usize) {
    gives_one_last_message(make, blocks, nak(), running);
}

/// The check of [`stops_what_it_started`] and [`naks_the_time_it_sent`]: the last message of a
/// wire that goes is `last`, and `told` says the receivers are due one.
fn gives_one_last_message(
    make: impl Fn() -> Box<dyn Node<f32>>,
    blocks: usize,
    last: Ump,
    told: fn(&[(u64, Ump)]) -> bool,
) {
    let mut edited = Rig::new(make(), &[]);
    let mut reference = Rig::new(make(), &[]);
    let mut heard = Vec::new();
    for _ in 0..blocks {
        let [a, b] = edited.render();
        assert_eq!([&a, &b], reference.render().each_ref(), "before the edits");
        heard.extend(b);
    }

    edited.disconnect_first();
    let [a, b] = edited.render();
    let [_, kept] = reference.render();
    assert_eq!(
        b, kept,
        "the kept wire in the block the other one was removed"
    );
    heard.extend(b);
    assert!(told(&heard), "the receivers were told nothing to end");
    assert!(
        a.len() == kept.len() + 1 && a[..kept.len()] == kept[..],
        "the removed wire gets the block's own messages and one more: {a:?} against {kept:?}"
    );
    assert_eq!(a[kept.len()].1, last, "the last message of the wire");

    let [a, b] = edited.render();
    let [_, kept] = reference.render();
    assert_eq!((a, &b), (Vec::new(), &kept), "a block after the wire went");
    heard.extend(b);

    assert!(
        told(&heard),
        "the receivers were told nothing to end at the end"
    );
    edited.remove_the_node();
    let [a, b] = edited.render();
    assert_eq!(a, Vec::new(), "the removed wire at the end");
    assert_eq!(
        b.iter().map(|&(_, packet)| packet).collect::<Vec<_>>(),
        [last],
        "the final call"
    );
    assert_eq!(
        edited.render(),
        [Vec::new(), Vec::new()],
        "after the node went"
    );
}

fn stop() -> Ump {
    Message::System(Group::MIN, System::RealTime(RealTime::Stop)).into()
}

/// The NAK to all devices with packet number 0.
fn nak() -> Ump {
    let nak = Handshake {
        flag: HandshakeFlag::Nak,
        packet: U7::MIN,
    };
    let message = Addressed {
        device_id: Recipient::AllCall,
        message: Universal::NonRealTime(NonRealTime::SampleDump(sample_dump::Message::Handshake(
            nak,
        ))),
    };
    let payload = message.payload();
    let mut packets = sysex7::Packets::from_part(Group::MIN, payload.as_slice(), Form::Complete);
    packets.next().expect("four bytes are one packet")
}

/// Whether a Quarter Frame is among `events`.
fn running(events: &[(u64, Ump)]) -> bool {
    events.iter().any(|(_, packet)| {
        matches!(
            packet.decode(),
            Ok(Message::System(_, System::Common(Common::QuarterFrame(_))))
        )
    })
}

/// Whether the last of the Start, Continue and Stop messages of `events` started the receiver.
fn rolling(events: &[(u64, Ump)]) -> bool {
    events
        .iter()
        .rev()
        .find_map(|(_, packet)| match packet.decode() {
            Ok(Message::System(_, System::RealTime(RealTime::Start | RealTime::Continue))) => {
                Some(true)
            }
            Ok(Message::System(_, System::RealTime(RealTime::Stop))) => Some(false),
            _ => None,
        })
        .unwrap_or(false)
}

/// A note as a Note Off names it: where it is, its number and the protocol its message is of.
type Note = (Address, u8, Protocol);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Protocol {
    Midi1,
    Midi2,
}

fn protocol(message: &Message) -> Protocol {
    match message {
        Message::Midi1ChannelVoice(..) => Protocol::Midi1,
        _ => Protocol::Midi2,
    }
}

/// The notes sounding after `events`, one for each Note On with no Note Off, in order.
fn sounding(events: &[(u64, Ump)]) -> Vec<Note> {
    let mut notes: Vec<Note> = Vec::new();
    for (_, packet) in events {
        let Ok(message) = packet.decode() else {
            continue;
        };
        if let Some((address, note)) = message.ended_note() {
            if let Some(index) = notes
                .iter()
                .position(|&(at, on, _)| (at, on) == (address, note.get()))
            {
                notes.remove(index);
            }
        } else if let Some((address, note)) = message.started_note() {
            notes.push((address, note.get(), protocol(&message)));
        }
    }
    notes.sort_unstable_by_key(|&(address, note, sent)| (order(address), note, sent));
    notes
}

fn order(address: Address) -> (u8, usize) {
    (address.group.get(), address.channel.index())
}

/// The notes `released` ends, sorted, and what else it holds. A Note On is a failure.
fn split(released: &[(u64, Ump)]) -> (Vec<Note>, Vec<Ump>) {
    let mut offs = Vec::new();
    let mut others = Vec::new();
    for &(_, packet) in released {
        let message: Option<Message> = packet.decode().ok();
        if let Some(message) = message.as_ref()
            && let Some((address, note)) = message.ended_note()
        {
            offs.push((address, note.get(), protocol(message)));
            continue;
        }
        assert!(
            message.as_ref().and_then(Message::started_note).is_none(),
            "a release starts a note: {packet:?}"
        );
        others.push(packet);
    }
    offs.sort_unstable_by_key(|&(address, note, sent)| (order(address), note, sent));
    (offs, others)
}

/// A source of the input, the node and two readers of its event output.
struct Rig {
    graph: Graph<f32>,
    renderer: Renderer<f32>,
    node: NodeKey,
    wires: [Wire; 2],
    heard: [Receiver<(u64, Ump)>; 2],
}

const SOURCE: NodeKey = NodeKey::new(1);
const NODE: NodeKey = NodeKey::new(2);
const READERS: [NodeKey; 2] = [NodeKey::new(3), NodeKey::new(4)];

impl Rig {
    fn new(node: Box<dyn Node<f32>>, input: &[(u64, Ump)]) -> Self {
        let parts = Graph::<f32>::builder()
            .max_block(MaxBlock::new(Samples::new(RELEASE_BLOCK)).expect("a block"))
            .workers(0)
            .build()
            .expect("a graph");
        let (mut graph, renderer) = (parts.graph, parts.renderer);
        let source = graph
            .add(SOURCE, Box::new(Source(input.to_vec())))
            .expect("the source");
        let declaration = graph.add(NODE, node).expect("the node");
        let [output] = declaration
            .event_outputs()
            .indices()
            .expect("one event output");
        if declaration.event_inputs().len() == 1 {
            let [from] = source.event_outputs().indices().expect("one output");
            let [to] = declaration.event_inputs().indices().expect("one input");
            graph
                .connect(Wire::event(Port::new(SOURCE, from), Port::new(NODE, to)))
                .expect("a wire into the node");
        }
        let mut heard = Vec::new();
        let wires = READERS.map(|key| {
            let (sender, receiver) = sync_channel(EVENTS);
            heard.push(receiver);
            let declaration = graph.add(key, Box::new(Reader(sender))).expect("a reader");
            let [to] = declaration.event_inputs().indices().expect("one input");
            let wire = Wire::event(Port::new(NODE, output), Port::new(key, to));
            graph.connect(wire).expect("a wire out of the node");
            wire
        });
        graph.commit().expect("a plan");
        Self {
            graph,
            renderer,
            node: NODE,
            wires,
            heard: heard.try_into().expect("two readers"),
        }
    }

    fn disconnect_first(&mut self) {
        assert!(self.graph.disconnect(self.wires[0]).expect("the wire"));
        self.graph.commit().expect("a plan");
    }

    fn remove_the_node(&mut self) {
        self.graph.remove(self.node).expect("the node");
        self.graph.commit().expect("a plan");
    }

    /// Renders a block and returns what reached each reader in it.
    fn render(&mut self) -> [Vec<(u64, Ump)>; 2] {
        self.renderer
            .render(Samples::new(RELEASE_BLOCK), |_, _, _| {});
        self.graph.reclaim();
        self.heard
            .each_ref()
            .map(|heard| heard.try_iter().collect())
    }
}

/// Gives each of its events in the block its frame is in.
struct Source(Vec<(u64, Ump)>);

struct SourceProcessor {
    events: Vec<(u64, Ump)>,
    out: EventOutput,
}

impl Node<f32> for Source {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let rate = u32::try_from(self.0.len().max(1))
            .ok()
            .and_then(FixedRate::new)
            .ok_or_else(|| PrepareError::failed("no rate"))?;
        let out = ports.event_output(rate);
        let events = self.0.clone();
        Ok((ports, Box::new(SourceProcessor { events, out })))
    }
}

impl Processor<f32> for SourceProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let start = io.output_frame().get();
        let end = start + io.block_frames().get() as u64;
        let mut out = io.event_output(self.out);
        for &(at, event) in &self.events {
            if (start..end).contains(&at) {
                let offset = Samples::new((at - start) as usize);
                out.push_at(offset, event).expect("it fits the port");
            }
        }
    }
}

/// Sends on what reaches it, with the frame it reached it at.
struct Reader(SyncSender<(u64, Ump)>);

struct ReaderProcessor {
    heard: SyncSender<(u64, Ump)>,
    input: EventInput,
}

impl Node<f32> for Reader {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let input = ports.event_input();
        let heard = self.0.clone();
        Ok((ports, Box::new(ReaderProcessor { heard, input })))
    }
}

impl Processor<f32> for ReaderProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let start = io.output_frame().get();
        for event in io.event_input(self.input).iter() {
            let at = start + event.offset.get() as u64;
            self.heard
                .try_send((at, *event.value))
                .expect("the reader has room");
        }
    }
}
