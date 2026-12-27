//! The events of the graph on their way to the plugin.

use std::ops::Range;

use std::iter::Peekable;

use arrayvec::ArrayVec;
use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_graph_node::{EventInput, Io, MAX_PORTS_PER_KIND};
use tutti_nodes_control::Ports;
use tutti_plugin::ump::Converter;
use tutti_plugin::{Accepts, MAX_SYSEX_BYTES};
use tutti_ump::Ump;
use tutti_ump::function_block::GroupsSpanned;
use tutti_ump::sender::Record;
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
    /// The notes the plugin holds from this port, to end them where their note-offs will not come.
    record: Record,
    refused: Losses,
}

impl InputPort {
    fn push<F: Float>(&mut self, plugin: &mut impl Hosted<F>, event: Timed<Ump>) {
        let (converter, port) = (&mut self.converter, self.port);
        let sent = self.record.send(event.value, |packet| {
            for given in converter.convert(port, packet) {
                plugin.event(Timed::new(event.offset, given));
            }
            true
        });
        // A note past those the record keeps: nothing could end it.
        if !sent {
            self.refused += Losses::refused(1);
        }
    }

    /// Ends every note the plugin holds from this port, and lifts the pedals left down.
    fn release<F: Float>(&mut self, plugin: &mut impl Hosted<F>, at: Samples) {
        let (converter, port) = (&mut self.converter, self.port);
        self.record.release(|packet| {
            for given in converter.convert(port, packet) {
                plugin.event(Timed::new(at, given));
            }
            true
        });
    }
}

impl EventsIn {
    pub(crate) fn new(
        ports: &mut Ports,
        accepts: &Accepts,
        groups: GroupsSpanned,
        bend_range: Semitones,
        notes: usize,
    ) -> Self {
        let inputs = (0..).zip(&accepts.event_inputs).map(|(port, accepts)| {
            let converter = Converter::new(groups, bend_range);
            InputPort {
                input: ports.event_input(),
                port,
                // A message is as long as a plugin can be given one.
                converter: if accepts.sysex {
                    converter.with_system_exclusive(MAX_SYSEX_BYTES)
                } else {
                    converter
                },
                record: Record::new(notes),
                refused: Losses::ZERO,
            }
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
        let mut ports = self.ports.iter();
        ports.any(|port| port.converter.has_notes_down())
    }

    /// Forgets the notes, after the plugin was reset.
    /// Ends every note the plugin holds, at the frame `at` of its call.
    pub(crate) fn release<F: Float>(&mut self, plugin: &mut impl Hosted<F>, at: Samples) {
        for port in &mut self.ports {
            port.release(plugin, at);
        }
    }

    /// Forgets the notes the plugin holds, which it was reset out of.
    pub(crate) fn clear(&mut self) {
        for port in &mut self.ports {
            port.record.release(|_| true);
            port.converter.clear();
        }
    }

    /// The messages that did not fit, or came in pieces.
    pub(crate) fn losses(&self) -> Losses {
        let ports = self.ports.iter();
        ports
            .map(|port| port.converter.counts().system_exclusive + port.refused)
            .sum()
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
