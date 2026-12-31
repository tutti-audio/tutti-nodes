//! The events of the graph on their way to the plugin.

use std::collections::VecDeque;
use std::iter::Peekable;
use std::ops::Range;

use arrayvec::ArrayVec;
use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_graph_controls::Ports;
use tutti_graph_node::{EventInput, Io, MAX_PORTS_PER_KIND};
use tutti_midi1::{FrameClock, Instant};
use tutti_plugin::ump::Converter;
use tutti_plugin::{Accepts, Event, MAX_SYSEX_BYTES};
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

    pub(crate) fn len(&self) -> u64 {
        self.events.len() as u64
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

/// The events the plugin had no room for in a call, which it is given first in its later ones, in
/// their order, as many in each as it has room for: a note-off among them is not lost. The wait
/// ends when all have gone, when the plugin refuses a whole block, or when there is no room here,
/// and then the plugin is reset.
#[derive(Debug)]
struct WaitingEvents {
    /// It is allocated once.
    events: VecDeque<Event<'static>>,
    /// There was no room here for one, or more: everything sounding is to be ended.
    has_overflowed: bool,
    /// Refusals the plugin counted as lost of events that waited here instead.
    deferred: Losses,
    /// System Exclusive messages that could not wait, without the plugin asked for them.
    dropped: Losses,
}

impl WaitingEvents {
    fn new() -> Self {
        Self {
            events: VecDeque::with_capacity(MAX_KEPT_EVENTS),
            has_overflowed: false,
            deferred: Losses::ZERO,
            dropped: Losses::ZERO,
        }
    }

    /// Gives `plugin` `event` at the frame `at`, or keeps it where there is no room, or where
    /// one before it waits.
    fn give<F: Float>(&mut self, plugin: &mut impl Hosted<F>, at: Samples, event: Event<'_>) {
        let is_behind = !self.events.is_empty() || self.has_overflowed;
        if !is_behind && plugin.event(Timed::new(at, event)) {
            return;
        }
        match owned(event) {
            Some(event) if !self.has_overflowed && self.events.len() < MAX_KEPT_EVENTS => {
                self.events.push_back(event);
                if !is_behind {
                    self.deferred += Losses::refused(1);
                }
            }
            // Its bytes are lent for this call alone.
            None => {
                if is_behind {
                    self.dropped += Losses::refused(1);
                }
            }
            Some(_) => {
                self.has_overflowed = true;
                if is_behind {
                    self.dropped += Losses::refused(1);
                }
            }
        }
    }
}

/// `event` with nothing borrowed, or `None` for one that is bytes.
fn owned(event: Event<'_>) -> Option<Event<'static>> {
    Some(match event {
        Event::NoteOn {
            port,
            channel,
            key,
            velocity,
            id,
        } => Event::NoteOn {
            port,
            channel,
            key,
            velocity,
            id,
        },
        Event::NoteOff {
            port,
            channel,
            key,
            velocity,
            id,
        } => Event::NoteOff {
            port,
            channel,
            key,
            velocity,
            id,
        },
        Event::NoteChoke {
            port,
            channel,
            key,
            id,
        } => Event::NoteChoke {
            port,
            channel,
            key,
            id,
        },
        Event::NoteExpression {
            port,
            channel,
            key,
            id,
            expression,
        } => Event::NoteExpression {
            port,
            channel,
            key,
            id,
            expression,
        },
        Event::Midi {
            port,
            channel,
            message,
        } => Event::Midi {
            port,
            channel,
            message,
        },
        _ => return None,
    })
}

/// The event inputs of the node.
#[derive(Debug)]
pub(crate) struct EventsIn {
    ports: Box<[InputPort]>,
    waiting_events: WaitingEvents,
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
    fn push<F: Float>(
        &mut self,
        plugin: &mut impl Hosted<F>,
        waiting_events: &mut WaitingEvents,
        event: Timed<Ump>,
        now: Instant,
    ) {
        let group = event.value.group();
        let reader = group.and_then(|group| self.input_readers.get_mut(usize::from(group.get())));
        // A System Reset turns every note off too, and no note-off follows it.
        let is_over = reader
            .and_then(|reader| reader.read(event.value, now))
            .is_some_and(|read| read.timed_out || matches!(read.input, Input::SystemReset));
        if is_over {
            self.release(plugin, waiting_events, event.offset);
        }
        let (converter, port) = (&mut self.converter, self.port);
        let sent = self.sent_notes.send(event.value, |packet| {
            for given in converter.convert(port, packet) {
                waiting_events.give(plugin, event.offset, given);
            }
            true
        });
        // A note past those the record keeps: nothing could end it.
        if !sent {
            self.refused += Losses::refused(1);
        }
    }

    /// Ends every note the plugin holds from this port, and lifts the pedals and
    /// switches (CC 64 to 69) left down.
    fn release<F: Float>(
        &mut self,
        plugin: &mut impl Hosted<F>,
        waiting_events: &mut WaitingEvents,
        at: Samples,
    ) {
        let (converter, port) = (&mut self.converter, self.port);
        self.sent_notes.release(|packet| {
            for given in converter.convert(port, packet) {
                waiting_events.give(plugin, at, given);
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
            waiting_events: WaitingEvents::new(),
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
                port.release(plugin, &mut self.waiting_events, place(offset));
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
                let event = Timed::new(at, *event.value);
                self.ports[port].push(plugin, &mut self.waiting_events, event, now);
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
                let event = Timed::new(Samples::ZERO, packet);
                port.push(plugin, &mut self.waiting_events, event, now);
            }
        }
    }

    /// Gives the plugin what it had no room for before. Call it first in a call of the plugin.
    /// Returns whether more waited than there is room to keep, and the plugin was reset: the
    /// notes it sent are over too.
    pub(crate) fn give_waiting_events<F: Float>(&mut self, plugin: &mut impl Hosted<F>) -> bool {
        if self.waiting_events.has_overflowed {
            // A note-off may be among what there was no room for here either.
            plugin.clear_sound();
            self.clear();
            return true;
        }
        while let Some(&event) = self.waiting_events.events.front() {
            if !plugin.event(Timed::new(Samples::ZERO, event)) {
                self.waiting_events.deferred += Losses::refused(1);
                break;
            }
            self.waiting_events.events.pop_front();
        }
        false
    }

    /// Whether something waits for room in the plugin.
    pub(crate) fn has_waiting_events(&self) -> bool {
        !self.waiting_events.events.is_empty() || self.waiting_events.has_overflowed
    }

    /// The refusals the plugin counted of events it gets all the same.
    pub(crate) fn deferred(&self) -> Losses {
        self.waiting_events.deferred
    }

    /// Takes note that the plugin counts from nothing again.
    pub(crate) fn forget_deferred(&mut self) {
        self.waiting_events.deferred = Losses::ZERO;
    }

    /// Takes over the notes sent through `old`, the inputs of the same plugin before its ports
    /// changed, to end them.
    pub(crate) fn take_notes_from(&mut self, old: &mut Self) {
        for (port, old) in self.ports.iter_mut().zip(&mut old.ports) {
            std::mem::swap(&mut port.sent_notes, &mut old.sent_notes);
            std::mem::swap(&mut port.converter, &mut old.converter);
        }
        std::mem::swap(
            &mut self.waiting_events.events,
            &mut old.waiting_events.events,
        );
        self.waiting_events.has_overflowed = old.waiting_events.has_overflowed;
    }

    /// Ends every note the plugin holds, at the frame `at` of its call.
    pub(crate) fn release<F: Float>(&mut self, plugin: &mut impl Hosted<F>, at: Samples) {
        for port in &mut self.ports {
            port.release(plugin, &mut self.waiting_events, at);
        }
    }

    /// Forgets the notes the plugin holds, which it was reset out of.
    pub(crate) fn clear(&mut self) {
        for port in &mut self.ports {
            port.sent_notes.release(|_| true);
            port.converter.clear();
        }
        // What still waited is not given to anything now.
        for _ in self.waiting_events.events.drain(..) {
            self.waiting_events.dropped += Losses::refused(1);
        }
        self.waiting_events.has_overflowed = false;
    }

    /// The messages that did not fit, or came in pieces.
    pub(crate) fn losses(&self) -> Losses {
        let ports = self.ports.iter();
        let ports: Losses = ports
            .map(|port| port.converter.counts().system_exclusive + port.refused)
            .sum();
        ports + self.waiting_events.dropped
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
