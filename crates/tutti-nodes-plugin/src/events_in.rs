//! The events of the graph on their way to the plugin.

use std::iter::Peekable;

use arrayvec::ArrayVec;
use tutti_events::{Events, Timed};
use tutti_graph_node::MAX_PORTS_PER_KIND;
use tutti_midi1::{FrameClock, Instant};
use tutti_plugin_types::{Event, MAX_SYSEX_BYTES, PushErrorKind};
use tutti_plugin_ump::Converter;
use tutti_ump::Ump;
use tutti_ump::function_block::GroupsSpanned;
use tutti_ump::sender::Record;
use tutti_units::{Frame, Losses, Samples, Semitones};
use tutti_voice_allocation::{DeviceId, Input, InputReader};

/// Gives the plugin an event, which it may refuse.
pub(crate) trait EventSink {
    fn give(&mut self, event: Timed<Event<'_>>) -> Result<(), PushErrorKind>;
}

/// What the events given to the plugin did not get to it as.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct InputLosses {
    pub(crate) input: Losses,
    pub(crate) unsupported: Losses,
}

impl InputLosses {
    fn count(&mut self, refused: PushErrorKind) {
        match refused {
            PushErrorKind::Full => self.input += Losses::lost(1),
            _ => self.unsupported += Losses::refused(1),
        }
    }
}

/// An event input of the plugin.
#[derive(Debug)]
pub(crate) struct InputPort {
    /// The plugin's index of the port.
    port: u16,
    /// Its own, since a converter tells notes apart by group and channel and not by port.
    converter: Converter,
    /// The notes the plugin holds from this port, to end them where their note-offs will not come.
    sent: Record,
    /// One reader for each of the plugin's groups, which tells when an input that sends Active
    /// Sensing went silent.
    readers: Box<[InputReader]>,
    /// What the converter had counted when it was last asked.
    counted_losses: InputLosses,
    /// What it was made with.
    made_with: (GroupsSpanned, Semitones, usize),
}

impl InputPort {
    pub(crate) fn new(
        port: u16,
        groups: GroupsSpanned,
        bend_range: Semitones,
        notes: usize,
    ) -> Self {
        Self {
            port,
            converter: Converter::new(groups, bend_range).with_system_exclusive(MAX_SYSEX_BYTES),
            sent: Record::new(notes),
            readers: (0..groups.get())
                .filter_map(tutti_ump::Group::new)
                .map(|group| InputReader::new(group, DeviceId::DEFAULT))
                .collect(),
            counted_losses: InputLosses::default(),
            made_with: (groups, bend_range, notes),
        }
    }

    /// Whether `other` was made for the same port and the same way, so that either can go on
    /// from what the other was given.
    pub(crate) fn is_like(&self, other: &Self) -> bool {
        self.port == other.port && self.made_with == other.made_with
    }

    /// Whether there is a note or a pedal of it to end.
    pub(crate) fn has_unended(&self) -> bool {
        self.sent.release_count() > 0
    }

    /// Gives `plugin` what the packet `event`, whose time is `now`, is.
    fn push(
        &mut self,
        plugin: &mut impl EventSink,
        lost: &mut InputLosses,
        event: Timed<Ump>,
        now: Instant,
    ) {
        let group = event.value.group();
        let reader = group.and_then(|group| self.readers.get_mut(usize::from(group.get())));
        // A System Reset turns every note off too, and no note-off follows it.
        let is_over = reader
            .and_then(|reader| reader.read(event.value, now))
            .is_some_and(|read| read.timed_out || matches!(read.input, Input::SystemReset));
        if is_over {
            self.release(plugin, lost, event.offset);
        }
        let (converter, port) = (&mut self.converter, self.port);
        let is_kept = self.sent.send(event.value, |packet| {
            for given in converter.convert(port, packet) {
                if let Err(refused) = plugin.give(Timed::new(event.offset, given)) {
                    lost.count(refused);
                }
            }
            true
        });
        // A note past those the record keeps: nothing could end it.
        if !is_kept {
            lost.input += Losses::refused(1);
        }
    }

    /// Ends every note the plugin holds from this port, and lifts the pedals and switches (CC 64
    /// to 69) left down.
    pub(crate) fn release(
        &mut self,
        plugin: &mut impl EventSink,
        lost: &mut InputLosses,
        at: Samples,
    ) {
        let (converter, port) = (&mut self.converter, self.port);
        self.sent.release(|packet| {
            for given in converter.convert(port, packet) {
                if let Err(refused) = plugin.give(Timed::new(at, given)) {
                    lost.count(refused);
                }
            }
            true
        });
    }

    /// Forgets what the plugin was given.
    pub(crate) fn forget_sent(&mut self) {
        self.sent.release(|_| true);
        self.converter.clear();
    }

    pub(crate) fn has_notes_down(&self) -> bool {
        self.converter.has_notes_down()
    }

    pub(crate) fn is_awaiting_input(&self) -> bool {
        self.readers
            .iter()
            .any(|reader| reader.deadline().is_some())
    }

    /// What the converter has counted since this was last asked.
    pub(crate) fn take_losses(&mut self) -> InputLosses {
        let counts = self.converter.counts();
        let now = InputLosses {
            input: counts.system_exclusive,
            unsupported: counts.not_channel_voice
                + counts.group
                + counts.controllers
                + counts.attributes
                + counts.tunings
                + counts.notes_evicted,
        };
        let since = InputLosses {
            input: now.input.saturating_sub(self.counted_losses.input),
            unsupported: now
                .unsupported
                .saturating_sub(self.counted_losses.unsupported),
        };
        self.counted_losses = now;
        since
    }
}

/// Ends the notes of the inputs that went silent by the frame `until`, each at the frame it did,
/// or at `from` for one that did before. `place` gives the plugin's frame of one of the block
/// that starts at `start`.
fn end_silent_inputs(
    ports: &mut [InputPort],
    clock: &FrameClock,
    plugin: &mut impl EventSink,
    lost: &mut InputLosses,
    (from, until): (Frame, Frame),
    (start, place): (Frame, Samples),
) {
    let now = clock.instant(until);
    for port in ports {
        let mut silent_since = None;
        for reader in &mut port.readers {
            let Some(deadline) = reader.deadline() else {
                continue;
            };
            if reader.on_timeout(now) {
                silent_since = Some(clock.frame(deadline));
            }
        }
        if let Some(since) = silent_since {
            let since = since.max(from).min(until);
            let offset = (since.get() - start.get()) as usize;
            port.release(plugin, lost, Samples::new(offset - place.get()));
        }
    }
}

/// Gives `plugin` the events of the frames `span` of the block at `start`, those of all ports in
/// one order of time, each at its frame counted from the start of the span. `events` has the
/// events of each port, in the order of `ports`. Returns whether there was one.
pub(crate) fn push<'a>(
    ports: &mut [InputPort],
    clock: &FrameClock,
    plugin: &mut impl EventSink,
    lost: &mut InputLosses,
    events: impl Iterator<Item = Events<'a, Ump>>,
    start: Frame,
    span: std::ops::Range<usize>,
) -> bool {
    // The graph refuses a node with more ports than this.
    let mut waiting: ArrayVec<Peekable<_>, MAX_PORTS_PER_KIND> = events
        .map(|events| {
            let events = events.iter();
            let events = events.skip_while(|event| event.offset.get() < span.start);
            events
                .take_while(|event| event.offset.get() < span.end)
                .peekable()
        })
        .collect();
    let mut any = false;
    let place = (start, Samples::new(span.start));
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
        end_silent_inputs(ports, clock, plugin, lost, (from, until), place);
        from = until;
        if let (Some(event), Some(input)) = (waiting[port].next(), ports.get_mut(port)) {
            let at = Samples::new(event.offset.get() - span.start);
            let event = Timed::new(at, *event.value);
            input.push(plugin, lost, event, clock.instant(until));
            any = true;
        }
    }
    let last = frame(span.end.saturating_sub(1).max(span.start));
    end_silent_inputs(ports, clock, plugin, lost, (from, last), place);
    any
}
