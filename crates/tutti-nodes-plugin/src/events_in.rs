//! The events of the graph on their way to the plugin.

use std::ops::Range;

use std::iter::Peekable;

use arrayvec::ArrayVec;
use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_graph_node::{EventInput, Io, MAX_PORTS_PER_KIND};
use tutti_midi1::data_format::system_exclusive;
use tutti_nodes_control::Ports;
use tutti_plugin::ump::Converter;
use tutti_plugin::{Accepts, Event, MAX_SYSEX_BYTES};
use tutti_ump::Ump;
use tutti_ump::assembler::Step;
use tutti_ump::function_block::GroupsSpanned;
use tutti_ump::sysex7::Assembler;
use tutti_units::{Losses, Samples, Semitones};

use crate::hosted::Hosted;

/// The event inputs of the node.
#[derive(Debug)]
pub(crate) struct EventsIn {
    ports: Box<[InputPort]>,
}

#[derive(Debug)]
struct InputPort {
    input: EventInput,
    /// The plugin's index of the port.
    port: u16,
    /// Its own, since a converter tells notes apart by group and channel and not by port.
    converter: Converter,
    /// `None` when the plugin's port takes no System Exclusive messages.
    sysex: Option<SysEx>,
    /// The keys that are down in each channel of each group.
    down: Box<[[u128; 16]]>,
}

#[derive(Debug)]
struct SysEx {
    assembler: Assembler<Box<[u8]>>,
    /// A whole message, with the bytes that begin and end it.
    message: Box<[u8]>,
}

impl SysEx {
    fn new(groups: GroupsSpanned) -> Self {
        // A message is as long as a plugin can be given one.
        let payload = MAX_SYSEX_BYTES - 2;
        Self {
            assembler: Assembler::boxed(payload, usize::from(groups.get()))
                .expect("there are at most sixteen groups, and the buffer is made for them"),
            message: vec![0; MAX_SYSEX_BYTES].into(),
        }
    }
}

impl InputPort {
    fn push<F: Float>(&mut self, plugin: &mut impl Hosted<F>, event: Timed<Ump>) {
        let (at, packet) = (event.offset, event.value);
        let group = packet.group().map_or(0, |group| usize::from(group.get()));
        // The converter counts a message of a group the node does not take.
        let sysex = self.sysex.as_mut().filter(|_| group < self.down.len());
        if let Some(sysex) = sysex {
            match sysex.assembler.push(packet) {
                Step::Ignored => {}
                Step::Complete(payload) => {
                    let bytes = system_exclusive(payload.bytes());
                    let length = bytes.len();
                    for (slot, byte) in sysex.message.iter_mut().zip(bytes) {
                        *slot = byte;
                    }
                    let data = &sysex.message[..length];
                    plugin.event(Timed::new(
                        at,
                        Event::SysEx {
                            port: self.port,
                            data,
                        },
                    ));
                    return;
                }
                _ => return,
            }
        }
        for event in self.converter.convert(self.port, packet) {
            // A packet of a group the node does not take has no event.
            let Some(down) = self.down.get_mut(group) else {
                break;
            };
            match *event {
                Event::NoteOn { channel, key, .. } => {
                    down[usize::from(channel) % 16] |= 1 << key.get();
                }
                Event::NoteOff { channel, key, .. } | Event::NoteChoke { channel, key, .. } => {
                    down[usize::from(channel) % 16] &= !(1 << key.get());
                }
                _ => {}
            }
            plugin.event(Timed::new(at, *event));
        }
    }
}

impl EventsIn {
    pub(crate) fn new(
        ports: &mut Ports,
        accepts: &Accepts,
        groups: GroupsSpanned,
        bend_range: Semitones,
    ) -> Self {
        let inputs = (0..)
            .zip(&accepts.event_inputs)
            .map(|(port, accepts)| InputPort {
                input: ports.event_input(),
                port,
                converter: Converter::new(groups, bend_range),
                sysex: accepts.sysex.then(|| SysEx::new(groups)),
                down: vec![[0; 16]; usize::from(groups.get())].into(),
            });
        Self {
            ports: inputs.collect(),
        }
    }

    /// Pushes the events in the frames `span` of the block to `plugin`, those of all ports in one
    /// order of time, each at the frame `place` gives for its own. Returns whether there was one.
    pub(crate) fn push<F: Float>(
        &mut self,
        plugin: &mut impl Hosted<F>,
        io: &Io<'_, '_, F>,
        span: &Range<usize>,
        place: impl Fn(Samples) -> Samples,
    ) -> bool {
        // The graph refuses a node with more ports than this.
        let mut waiting: ArrayVec<Peekable<_>, MAX_PORTS_PER_KIND> = self
            .ports
            .iter()
            .map(|port| {
                let events = io.event_input(port.input).iter();
                let events = events.skip_while(|event| event.offset.get() < span.start);
                events
                    .take_while(|event| event.offset.get() < span.end)
                    .peekable()
            })
            .collect();
        let mut any = false;
        loop {
            let next = waiting
                .iter_mut()
                .enumerate()
                .filter_map(|(port, events)| Some((events.peek()?.offset, port)))
                .min();
            let Some((_, port)) = next else {
                return any;
            };
            if let Some(event) = waiting[port].next() {
                let at = place(event.offset);
                self.ports[port].push(plugin, Timed::new(at, *event.value));
                any = true;
            }
        }
    }

    /// Whether a note is down.
    pub(crate) fn has_notes(&self) -> bool {
        {
            let mut channels = self
                .ports
                .iter()
                .flat_map(|port| port.down.iter().flatten());
            channels.any(|&keys| keys != 0)
        }
    }

    /// Forgets the notes, after the plugin was reset.
    pub(crate) fn clear(&mut self) {
        for port in &mut self.ports {
            port.converter.clear();
            port.down.fill([0; 16]);
        }
    }

    /// The messages that did not fit, or came in pieces.
    pub(crate) fn losses(&self) -> Losses {
        let sysex = self.ports.iter().filter_map(|port| port.sysex.as_ref());
        sysex.map(|sysex| sysex.assembler.losses()).sum()
    }

    /// The messages a plugin has no event for.
    pub(crate) fn unsupported(&self) -> Losses {
        let counts = self.ports.iter().map(|port| port.converter.counts());
        counts
            .map(|counts| {
                counts.not_channel_voice
                    + counts.group
                    + counts.controllers
                    + counts.attributes
                    + counts.tunings
                    + counts.notes_evicted
            })
            .sum()
    }
}
