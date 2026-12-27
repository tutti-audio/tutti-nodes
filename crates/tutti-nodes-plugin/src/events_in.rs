//! The events of the graph on their way to the plugin.

use std::ops::Range;

use std::iter::Peekable;

use arrayvec::ArrayVec;
use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_graph_node::{EventInput, Io, MAX_PORTS_PER_KIND};
use tutti_midi1::{FrameClock, Instant};
use tutti_nodes_control::Ports;
use tutti_plugin::ump::Converter;
use tutti_plugin::{Accepts, MAX_SYSEX_BYTES};
use tutti_ump::Ump;
use tutti_ump::function_block::GroupsSpanned;
use tutti_ump::sender::Record;
use tutti_units::{Frame, Losses, SampleRate, Samples, Semitones};
use tutti_voice_allocation::{DeviceId, Input, InputReader};

use crate::hosted::Hosted;

/// The most events a node keeps for a plugin it cannot reach.
const MAX_KEPT_EVENTS: usize = 1024;

/// The events of the blocks in which a node could not reach its plugin, for the next one in which
/// it can.
#[derive(Debug)]
pub(crate) struct KeptEvents {
    /// Each with the place of its port, in the order they came. It is allocated once.
    events: Vec<(usize, Ump)>,
    /// There was no room for one, or more: every sounding note is to be ended.
    pub(crate) has_overflowed: bool,
}

impl KeptEvents {
    pub(crate) fn new(ports: usize) -> Self {
        Self {
            events: Vec::with_capacity(if ports == 0 { 0 } else { MAX_KEPT_EVENTS }),
            has_overflowed: false,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.events.is_empty() && !self.has_overflowed
    }

    pub(crate) fn clear(&mut self) {
        self.events.clear();
        self.has_overflowed = false;
    }

    /// Keeps the events of the block at the node's event inputs `ports`, and returns how many
    /// there was no room for. After one of those, none is kept: they would come out of order.
    pub(crate) fn keep_block<F: Float>(&mut self, ports: &[EventInput], io: &Io<'_, '_, F>) -> u64 {
        // The graph refuses a node with more ports than this.
        let mut waiting: ArrayVec<Peekable<_>, MAX_PORTS_PER_KIND> = ports
            .iter()
            .map(|&port| io.event_input(port).iter().peekable())
            .collect();
        let mut lost = 0;
        loop {
            let next = waiting
                .iter_mut()
                .enumerate()
                .filter_map(|(port, events)| Some((events.peek()?.offset, port)))
                .min();
            let Some((_, port)) = next else {
                return lost;
            };
            let Some(event) = waiting[port].next() else {
                return lost;
            };
            if self.has_overflowed || self.events.len() == self.events.capacity() {
                self.has_overflowed = true;
                lost += 1;
            } else {
                self.events.push((port, *event.value));
            }
        }
    }
}

/// The event inputs of the node.
#[derive(Debug)]
pub(crate) struct EventsIn {
    ports: Box<[InputPort]>,
    /// Makes times of the frames of the node's output, for the input input_readers.
    clock: FrameClock,
}

#[derive(Debug)]
struct InputPort {
    input: EventInput,
    /// The plugin's index of the port.
    port: u16,
    /// Its own, since a converter tells notes apart by group and channel and not by port.
    converter: Converter,
    /// The notes the plugin holds from this port, to end them where their note-offs will not come.
    sent_notes: Record,
    /// One reader for each of the plugin's groups, which tells when an input that sends Active
    /// Sensing went silent.
    input_readers: Box<[InputReader]>,
    refused: Losses,
}

impl InputPort {
    /// Pushes `event`, whose time is `now`.
    fn push<F: Float>(&mut self, plugin: &mut impl Hosted<F>, event: Timed<Ump>, now: Instant) {
        let group = event.value.group();
        let reader = group.and_then(|group| self.input_readers.get_mut(usize::from(group.get())));
        // A System Reset turns every note off too, and no note-off follows it.
        let is_over = reader
            .and_then(|reader| reader.read(event.value, now))
            .is_some_and(|read| read.timed_out || matches!(read.input, Input::SystemReset));
        if is_over {
            self.release(plugin, event.offset);
        }
        let (converter, port) = (&mut self.converter, self.port);
        let sent = self.sent_notes.send(event.value, |packet| {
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
        self.sent_notes.release(|packet| {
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
        rate: SampleRate,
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
                sent_notes: Record::new(notes),
                input_readers: (0..groups.get())
                    .filter_map(tutti_ump::Group::new)
                    .map(|group| InputReader::new(group, DeviceId::DEFAULT))
                    .collect(),
                refused: Losses::ZERO,
            }
        });
        Self {
            ports: inputs.collect(),
            clock: FrameClock::new(rate),
        }
    }

    /// Whether an input that sends Active Sensing is being waited on: it may go silent, and then
    /// its notes are ended.
    pub(crate) fn is_awaiting_input(&self) -> bool {
        let mut input_readers = self.ports.iter().flat_map(|port| &port.input_readers);
        input_readers.any(|reader| reader.deadline().is_some())
    }

    /// Ends the notes of the inputs that went silent by the frame `until`, each at the frame it
    /// did, or at `from` for one that did before.
    fn end_silent_inputs<F: Float>(
        &mut self,
        plugin: &mut impl Hosted<F>,
        (from, until): (Frame, Frame),
        start: Frame,
        place: &impl Fn(Samples) -> Samples,
    ) {
        let clock = &self.clock;
        for port in &mut self.ports {
            let now = clock.instant(until);
            let mut silent_since = None;
            for reader in &mut port.input_readers {
                let Some(deadline) = reader.deadline() else {
                    continue;
                };
                if reader.on_timeout(now) {
                    silent_since = Some(clock.frame(deadline));
                }
            }
            if let Some(since) = silent_since {
                let since = since.max(from).min(until);
                let offset = Samples::new((since.get() - start.get()) as usize);
                port.release(plugin, place(offset));
            }
        }
    }

    /// Pushes the events in the frames `span` of the block to `plugin`, those of all ports in one
    /// order of time, each at the frame `place` gives for its own. Returns whether there was one.
    pub(crate) fn push<F: Float>(
        &mut self,
        plugin: &mut impl Hosted<F>,
        io: &Io<'_, '_, F>,
        start: Frame,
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
        let frame = |offset: usize| start + Samples::new(offset);
        let mut from = frame(span.start);
        loop {
            let next = waiting
                .iter_mut()
                .enumerate()
                .filter_map(|(port, events)| Some((events.peek()?.offset, port)))
                .min();
            let Some((offset, port)) = next else {
                break;
            };
            let until = frame(offset.get());
            self.end_silent_inputs(plugin, (from, until), start, &place);
            from = until;
            if let Some(event) = waiting[port].next() {
                let at = place(event.offset);
                let now = self.clock.instant(until);
                self.ports[port].push(plugin, Timed::new(at, *event.value), now);
                any = true;
            }
        }
        let last = frame(span.end.saturating_sub(1).max(span.start));
        self.end_silent_inputs(plugin, (from, last), start, &place);
        any
    }

    /// Whether a note is down.
    pub(crate) fn has_notes(&self) -> bool {
        let mut ports = self.ports.iter();
        ports.any(|port| port.converter.has_notes_down())
    }

    /// Gives the plugin the events of a node that could not give them in their block, all at the
    /// start of this one, at the frame `start`, and in their order.
    pub(crate) fn replay_events<F: Float>(
        &mut self,
        plugin: &mut impl Hosted<F>,
        kept: &KeptEvents,
        start: Frame,
    ) {
        let now = self.clock.instant(start);
        for &(port, packet) in &kept.events {
            if let Some(port) = self.ports.get_mut(port) {
                port.push(plugin, Timed::new(Samples::ZERO, packet), now);
            }
        }
    }

    /// Takes over the notes sent through `old`, the inputs of the same plugin before its ports
    /// changed, to end them.
    pub(crate) fn take_notes_from(&mut self, old: &mut Self) {
        for (port, old) in self.ports.iter_mut().zip(&mut old.ports) {
            std::mem::swap(&mut port.sent_notes, &mut old.sent_notes);
            std::mem::swap(&mut port.converter, &mut old.converter);
        }
    }

    /// Ends every note the plugin holds, at the frame `at` of its call.
    pub(crate) fn release<F: Float>(&mut self, plugin: &mut impl Hosted<F>, at: Samples) {
        for port in &mut self.ports {
            port.release(plugin, at);
        }
    }

    /// Forgets the notes the plugin holds, which it was reset out of.
    pub(crate) fn clear(&mut self) {
        for port in &mut self.ports {
            port.sent_notes.release(|_| true);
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
