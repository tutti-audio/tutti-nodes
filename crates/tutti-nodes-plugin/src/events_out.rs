//! The events of the plugin on their way to the graph.

use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_graph_node::{EventOutput, EventWriter, Io};
use tutti_midi1::channel_voice::NoteNumber;
use tutti_plugin::ump::to_ump;
use tutti_plugin::{Capacity, OutEvent, OutNoteId, Output};
use tutti_ump::{Group, Ump, midi2};
use tutti_units::{Losses, RoundFrom, Samples, Velocity};

/// The event outputs of the node.
#[derive(Debug)]
pub(crate) struct EventsOut {
    ports: Box<[EventOutput]>,
    /// The events a port takes in a block, which are the events a plugin can write in one call.
    room: usize,
    sounding: Sounding,
    refused: Losses,
}

/// A note the plugin started and has not released on the wires.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Note {
    port: u16,
    channel: u16,
    key: NoteNumber,
    id: Option<OutNoteId>,
    /// The plugin sends no note-off, or its note-off found no room.
    over: bool,
}

impl Note {
    /// The packets of its note-off.
    fn off(self) -> impl Iterator<Item = Ump> {
        let off = OutEvent::NoteOff {
            port: self.port,
            channel: self.channel,
            key: self.key,
            // Nobody measured the release.
            velocity: Velocity::round_from(midi2::Velocity::DEFAULT_RELEASE),
            id: self.id,
        };
        to_ump(&off, Group::MIN).into_iter().flatten()
    }
}

/// The notes the plugin has sounding, as many as fit.
#[derive(Debug)]
struct Sounding {
    /// Never longer than `most`, which is allocated.
    notes: Vec<Note>,
    most: usize,
}

impl Sounding {
    fn new(most: usize) -> Self {
        Self {
            notes: Vec::with_capacity(most),
            most,
        }
    }

    fn is_full(&self) -> bool {
        self.notes.len() >= self.most
    }

    /// Adds a note; without room it is not added.
    fn start(&mut self, note: Note) {
        if !self.is_full() {
            self.notes.push(note);
        }
    }

    /// Returns the place of the oldest note the note-off is for.
    fn find(&self, off: Note) -> Option<usize> {
        let is_it = |note: &Note| {
            note.port == off.port
                && !note.over
                && match (note.id, off.id) {
                    (Some(id), Some(off)) => id == off,
                    _ => note.channel == off.channel && note.key == off.key,
                }
        };
        self.notes.iter().position(is_it)
    }

    /// The notes of `port` that a note expression is for: what it does not name is any.
    fn matching(
        &self,
        port: u16,
        channel: Option<u16>,
        key: Option<NoteNumber>,
        id: Option<OutNoteId>,
    ) -> impl Iterator<Item = Note> + Clone {
        self.notes.iter().copied().filter(move |note| {
            note.port == port
                && channel.is_none_or(|channel| channel == note.channel)
                && key.is_none_or(|key| key == note.key)
                && id.is_none_or(|id| Some(id) == note.id)
        })
    }
}

impl EventsOut {
    pub(crate) fn new(ports: Box<[EventOutput]>, capacity: &Capacity) -> Self {
        let size = |n: std::num::NonZeroU32| usize::try_from(n.get()).unwrap_or(usize::MAX);
        let notes = if ports.is_empty() {
            0
        } else {
            size(capacity.notes)
        };
        Self {
            ports,
            room: size(capacity.out_events),
            sounding: Sounding::new(notes),
            refused: Losses::ZERO,
        }
    }

    /// Ends every note, after the plugin was reset: [`write`](Self::write) sends the note-offs, as
    /// the ports have room.
    pub(crate) fn end_notes(&mut self) {
        for note in &mut self.sounding.notes {
            note.over = true;
        }
    }

    /// Writes the note-offs that are due, and the events of `output`, to the ports they are of. The
    /// plugin's call began at the frame `start` of the block. Returns whether there was one, or a
    /// note-off is still due.
    pub(crate) fn write<F: Float>(
        &mut self,
        output: &Output,
        io: &mut Io<'_, '_, F>,
        start: Samples,
    ) -> bool {
        let due = |notes: &[Note]| notes.iter().any(|note| note.over);
        let any = due(&self.sounding.notes) || output.events().next().is_some();
        let has = |port: u16| usize::from(port) < self.ports.len();
        let without_port = output
            .events()
            .filter(|event| !port_of(&event.value).is_some_and(has))
            .count();
        self.refused += Losses::refused(without_port as u64);
        for (port, &event_output) in (0..).zip(&self.ports) {
            let events = || {
                output
                    .events()
                    .filter(|event| port_of(&event.value) == Some(port))
            };
            let single = events().filter(|event| !matches!(event.value, OutEvent::SysEx { .. }));
            // Each event but a SysEx message is one packet. What is left after those is for the messages that are
            // several, so that a long one never takes the room of a note-off.
            let single = single.count();
            let mut writer = io.event_output(event_output);
            // An earlier call in the block has taken some of the room.
            let mut spare = self.room.saturating_sub(writer.len() + single);
            self.sounding.notes.retain(|note| {
                let due = note.over && note.port == port;
                let sent = due
                    && note
                        .off()
                        .all(|packet| writer.push_at(start, packet).is_ok());
                spare -= usize::from(sent).min(spare);
                !sent
            });
            for event in events() {
                let event = Timed::new(start + event.offset, event.value);
                if !write_event(&mut self.sounding, &mut writer, &event, &mut spare) {
                    self.refused += Losses::refused(1);
                }
            }
        }
        any || due(&self.sounding.notes)
    }

    /// Whether a note is sounding.
    pub(crate) fn has_notes(&self) -> bool {
        !self.sounding.notes.is_empty()
    }

    /// Writes a note-off for each note of `port` that is sounding.
    /// The notes sounding on the wires.
    pub(crate) fn sounding(&self) -> &[Note] {
        &self.sounding.notes
    }

    /// Forgets the notes, which have been released on the wires.
    pub(crate) fn forget(&mut self) {
        self.sounding.notes.clear();
    }

    pub(crate) fn losses(&self) -> Losses {
        self.refused
    }
}

/// Releases `note` on `events`, at `at`, and returns whether there was room.
fn release_note(note: &Note, at: Samples, events: &mut EventWriter<'_>) -> bool {
    note.off().all(|packet| events.push_at(at, packet).is_ok())
}

/// Releases those of `notes` that are on the wires of `output`, one of the node's event outputs
/// `ports`. Those without room stay in `notes`.
pub(crate) fn release_wire(
    notes: &mut Vec<Note>,
    ports: &[EventOutput],
    output: EventOutput,
    events: &mut EventWriter<'_>,
) {
    notes.retain(|note| {
        ports.get(usize::from(note.port)) != Some(&output)
            || !release_note(note, Samples::ZERO, events)
    });
}

/// Releases `notes` on the node's event outputs `ports`, at `at`. Those without room stay.
pub(crate) fn release_all<F: Float>(
    notes: &mut Vec<Note>,
    ports: &[EventOutput],
    at: Samples,
    io: &mut Io<'_, '_, F>,
) {
    notes.retain(|note| match ports.get(usize::from(note.port)) {
        Some(&output) => !release_note(note, at, &mut io.event_output(output)),
        None => false,
    });
}

/// The plugin's port the event is of, or `None` for a kind of event this crate does not know.
fn port_of(event: &OutEvent<'_>) -> Option<u16> {
    match *event {
        OutEvent::NoteOn { port, .. }
        | OutEvent::NoteOff { port, .. }
        | OutEvent::Midi { port, .. }
        | OutEvent::NoteExpression { port, .. }
        | OutEvent::SysEx { port, .. } => Some(port),
        _ => None,
    }
}

/// Writes one event, all of it or nothing, and returns whether it did.
fn write_event(
    sounding: &mut Sounding,
    writer: &mut EventWriter<'_>,
    event: &Timed<OutEvent<'_>>,
    spare: &mut usize,
) -> bool {
    let at = event.offset;
    let mut write = |event: &OutEvent<'_>| {
        to_ump(event, Group::MIN)
            .is_ok_and(|mut packets| packets.all(|packet| writer.push_at(at, packet).is_ok()))
    };
    match event.value {
        OutEvent::NoteOn {
            port,
            channel,
            key,
            id,
            ..
        } => {
            // A note that could not be released when the node is removed is not started.
            if sounding.is_full() || !write(&event.value) {
                return false;
            }
            sounding.start(Note {
                port,
                channel,
                key,
                id,
                over: false,
            });
            true
        }
        OutEvent::NoteOff {
            port,
            channel,
            key,
            id,
            ..
        } => {
            let note = sounding.find(Note {
                port,
                channel,
                key,
                id,
                over: false,
            });
            let written = write(&event.value);
            let Some(at) = note else {
                return written;
            };
            if written {
                sounding.notes.remove(at);
            } else {
                // It goes out with the next block.
                sounding.notes[at].over = true;
            }
            true
        }
        OutEvent::NoteExpression {
            port,
            channel,
            key,
            id,
            expression,
        } => {
            if channel.is_some() && key.is_some() {
                return write(&event.value);
            }
            let notes = sounding.matching(port, channel, key, id);
            let more = notes.clone().count().checked_sub(1);
            let Some(left) = more.and_then(|more| spare.checked_sub(more)) else {
                return false;
            };
            *spare = left;
            notes.fold(true, |all, note| {
                let one = OutEvent::NoteExpression {
                    port,
                    channel: Some(note.channel),
                    key: Some(note.key),
                    id: note.id,
                    expression,
                };
                write(&one) && all
            })
        }
        OutEvent::SysEx { .. } => {
            let packets = to_ump(&event.value, Group::MIN).map(|packets| packets.len());
            let Some(left) = packets.ok().and_then(|packets| spare.checked_sub(packets)) else {
                return false;
            };
            *spare = left;
            write(&event.value)
        }
        _ => write(&event.value),
    }
}
