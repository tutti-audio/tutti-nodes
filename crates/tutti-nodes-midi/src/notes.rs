//! The processor of the nodes that keep notes: a [`Relay`] and where its settings are read.

use crate::readings::NoteCounters;
use tutti_buffers::Float;
use tutti_graph_node::{
    Declaration, EventInput, EventOutput, EventWriter, FixedRate, Io, Processor, RelativeRate,
};
use tutti_midi_effects::{Counts, NoteMap};
use tutti_ump::sender::Relay;
use tutti_units::{Frame, Samples};

use crate::events::each_event;
use crate::stepped::final_call_rate;

/// The most notes a sender is made for, which is the largest rate an output can declare.
pub(crate) const MOST_NOTES: usize = 1 << 20;

/// The settings of a node that keeps notes, as its processor reads them.
pub(crate) trait Settings: Send + 'static {
    /// What the sender reads.
    type Map: NoteMap;

    /// Calls `with` with the settings in force now.
    fn read(&mut self, first: Frame, with: impl FnOnce(&Self::Map));

    /// Whether the settings were written since the last [`read`](Self::read).
    fn written(&mut self) -> bool;
}

/// The ports and the processor of a node that keeps `capacity` notes.
///
/// The output's rate is one event for each event of the input, and on top of that one for each
/// note the sender keeps: one All Notes Off ends them all, a Note Off for each from the one event.
/// The node asks for a final call with room for the sender's releases, which it gives over a
/// removed wire and when it is removed.
pub(crate) fn prepare<F: Float, S: Settings>(
    capacity: usize,
    settings: S,
    readings: NoteCounters,
) -> (Declaration, Box<dyn Processor<F>>) {
    let capacity = capacity.min(MOST_NOTES);
    let sender = Relay::new(capacity);
    // One All Notes Off ends every note it keeps.
    let kept = u32::try_from(sender.capacity())
        .ok()
        .and_then(FixedRate::new)
        .unwrap_or(FixedRate::ZERO);
    let mut ports = Declaration::new();
    let input = ports.event_input();
    let output = ports.event_output(RelativeRate::new(kept).with_term(input, 1));
    ports.set_final_call(final_call_rate(sender.max_releases()));
    let processor = Notes {
        input,
        output,
        sender,
        settings,
        readings,
        seen: Counts::default(),
    };
    (ports, Box::new(processor))
}

struct Notes<S> {
    input: EventInput,
    output: EventOutput,
    sender: Relay,
    settings: S,
    readings: NoteCounters,
    /// The sender's counts as the readings have them.
    seen: Counts,
}

impl<F: Float, S: Settings> Processor<F> for Notes<S> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let Self {
            input,
            output,
            sender,
            settings,
            ..
        } = self;
        settings.read(io.output_frame(), |map| {
            let mut out = io.event_output(*output);
            sender.flush(|packet| out.push_at(Samples::ZERO, packet).is_ok());
            each_event(io, *input, *output, |at, packet, out| {
                // What was not sent is counted, and read below.
                let _ = sender.send_mapped(packet, map, |packet| out.push_at(at, packet).is_ok());
            });
        });
        self.readings.add(self.sender.counts(), &mut self.seen);
        if self.sender.pending() == 0 {
            io.report_idle();
        }
    }

    fn end(&mut self, io: &mut Io<'_, '_, F>) {
        let mut out = io.event_output(self.output);
        self.sender
            .for_each_release(|packet| out.push_at(Samples::ZERO, packet).is_ok());
    }

    fn release(&mut self, _: EventOutput, events: &mut EventWriter<'_>) {
        self.sender
            .for_each_release(|packet| events.push_at(Samples::ZERO, packet).is_ok());
    }

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        self.settings.written()
    }
}
