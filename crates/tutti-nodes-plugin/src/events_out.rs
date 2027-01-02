//! The events of the plugin on their way to the graph.

use tutti_events::Timed;
use tutti_graph_node::EventWriter;
use tutti_plugin_types::OutEvent;
use tutti_plugin_ump::{ToUmpError, to_ump};
use tutti_ump::Group;
use tutti_ump::sender::Record;
use tutti_units::{Losses, Samples};

/// What the events of the plugin did not get to the graph as.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct OutputLosses {
    pub(crate) output: Losses,
    pub(crate) unsupported: Losses,
}

/// The plugin's port the event is of, or `None` for a kind of event this crate does not know.
pub(crate) fn port_of(event: &OutEvent<'_>) -> Option<u16> {
    match *event {
        OutEvent::NoteOn { port, .. }
        | OutEvent::NoteOff { port, .. }
        | OutEvent::Midi { port, .. }
        | OutEvent::NoteExpression { port, .. }
        | OutEvent::SysEx { port, .. } => Some(port),
        _ => None,
    }
}

/// Writes one event of the plugin to its port, and keeps in `sent` what it leaves sounding.
pub(crate) fn write(
    sent: &mut Record,
    writer: &mut EventWriter<'_>,
    event: &Timed<OutEvent<'_>>,
    lost: &mut OutputLosses,
) {
    let at: Samples = event.offset;
    // A message has no place for a note id, and one with no key names no note.
    let packets = match to_ump(&event.value, Group::MIN) {
        Ok(packets) => packets,
        Err(ToUmpError::SysEx(_)) => {
            lost.output += Losses::refused(1);
            return;
        }
        Err(_) => {
            lost.unsupported += Losses::refused(1);
            return;
        }
    };
    let mut is_written = true;
    for packet in packets {
        is_written &= sent.send(packet, |packet| writer.push_at(at, packet).is_ok());
    }
    if !is_written {
        lost.output += Losses::refused(1);
    }
}
