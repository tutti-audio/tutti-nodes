//! [`ToMidi1`].

use tutti_buffers::Float;
use tutti_graph_node::{
    Declaration, EventInput, EventOutput, EventWriter, FixedRate, Io, Node, PrepareContext,
    PrepareError, Processor, RelativeRate,
};
use tutti_midi_effects::SentNotes;
use tutti_rt_metrics::SharedCounter;
use tutti_ump::translation::Translation;
use tutti_ump::{Message, Ump, byte_stream};
use tutti_units::Losses;

use crate::NOTES;
use crate::events::each_event;
use crate::sent::{keep_for, releases};

/// The most MIDI 1.0 messages one MIDI 2.0 message becomes: the four Control Changes of a
/// Registered or Assignable Controller (M2-104 Appendix D.2.3).
const MOST_MESSAGES: u32 = 4;

/// Translates the MIDI 2.0 channel voice messages of its event input to the MIDI 1.0 Protocol, by
/// the Default Translation of M2-104 Appendix D.2 and M2-115
/// ([`Message::to_midi1`](tutti_ump::Message::to_midi1)).
///
/// The ports are one event input and one event output. Each MIDI 2.0 channel voice message
/// becomes MIDI 1.0 channel voice packets on its Group, at its frame:
///
/// - a Note On velocity never becomes 0, which would be a Note Off (D.2.1), and an attribute is
///   not written;
/// - a Registered or Assignable Controller becomes four Control Changes (D.2.3), and a Program
///   Change with a bank becomes three messages (D.2.4);
/// - a message with no MIDI 1.0 form (the per-note controllers, Per-Note Pitch Bend and Per-Note
///   Management, and the relative controllers, D.2.8) is not sent, and is counted.
///
/// Every other packet passes as it is: a MIDI 1.0 message is already one, and a Universal MIDI
/// Packet of any other type belongs to neither protocol.
///
/// The output declares four events for each event of the input. The node reports idle in every
/// call.
///
/// It keeps the notes it sent, [`NOTES`] of them unless made
/// [`with_capacity`](Self::with_capacity), and asks the graph for a final call: a removed wire
/// out of it, and its own removal, give a MIDI 1.0 Note Off for each note sent in MIDI 1.0, and
/// a MIDI 2.0 one for a MIDI 2.0 Note On that passed
/// ([`SentNotes`] has the rules). The damper, Sostenuto and Hold 2 pedals it sent
/// and left down are lifted after the Note Offs. A Note On past the capacity is
/// not sent, and counted with what the output refused.
///
/// ```
/// use tutti_nodes_midi::{ToMidi1, Translation};
///
/// let (_node, readings) = ToMidi1::new(Translation::Default);
/// assert_eq!(readings.untranslatable.get().total(), 0);
/// ```
#[derive(Debug)]
pub struct ToMidi1 {
    extremes: Translation,
    capacity: usize,
    readings: ToMidi1Readings,
}

/// The counts of a [`ToMidi1`]. Each counts from when the node was made, and a clone reads the
/// same count.
#[derive(Clone, Debug)]
pub struct ToMidi1Readings {
    /// The messages that have no MIDI 1.0 form, and were not sent (`refused`).
    pub untranslatable: SharedCounter<Losses>,
    /// The packets the output refused, and the Note Ons past the node's capacity.
    pub losses: SharedCounter<Losses>,
}

impl ToMidi1 {
    /// A node that writes the smallest and the largest MIDI 1.0 values as `extremes` says
    /// (M2-104 Appendix D.1.5), and its counts.
    #[must_use]
    pub fn new(extremes: Translation) -> (Self, ToMidi1Readings) {
        let readings = ToMidi1Readings {
            untranslatable: SharedCounter::new(),
            losses: SharedCounter::new(),
        };
        let node = Self {
            extremes,
            capacity: NOTES,
            readings: readings.clone(),
        };
        (node, readings)
    }

    /// The node keeping `notes` notes it sent ([`NOTES`] without this).
    #[must_use]
    pub fn with_capacity(mut self, notes: usize) -> Self {
        self.capacity = notes;
        self
    }
}

impl<F: Float> Node<F> for ToMidi1 {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let input = ports.event_input();
        let rate = RelativeRate::new(FixedRate::ZERO).with_term(input, MOST_MESSAGES);
        let output = ports.event_output(rate);
        let sent = keep_for(&mut ports, self.capacity);
        let processor = ToMidi1Processor {
            input,
            output,
            extremes: self.extremes,
            sent,
            readings: self.readings.clone(),
        };
        Ok((ports, Box::new(processor)))
    }
}

struct ToMidi1Processor {
    input: EventInput,
    output: EventOutput,
    extremes: Translation,
    sent: SentNotes,
    readings: ToMidi1Readings,
}

impl<F: Float> Processor<F> for ToMidi1Processor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let extremes = self.extremes;
        let (mut untranslatable, mut refused) = (0, 0);
        let sent = &mut self.sent;
        each_event(io, self.input, self.output, |at, packet, out| {
            let mut send = |packet| {
                let taken = sent.send(packet, |packet| out.push_at(at, packet).is_ok());
                refused += u64::from(!taken);
            };
            match packet.decode() {
                Ok(message @ Message::Midi2ChannelVoice(address, _)) => {
                    match message.to_midi1(extremes) {
                        // Each is one whole channel voice message, so each is read.
                        Ok(messages) => messages
                            .filter_map(|bytes| {
                                byte_stream::parse_exact(address.group, bytes.as_slice())
                            })
                            .for_each(|message| send(Ump::from(message))),
                        Err(_) => untranslatable += 1,
                    }
                }
                _ => send(packet),
            }
        });
        if untranslatable > 0 {
            self.readings
                .untranslatable
                .add(Losses::refused(untranslatable));
        }
        if refused > 0 {
            self.readings.losses.add(Losses::refused(refused));
        }
        io.report_idle();
    }

    fn end(&mut self, io: &mut Io<'_, '_, F>) {
        releases(&self.sent, &mut io.event_output(self.output));
    }

    fn release(&mut self, _: EventOutput, events: &mut EventWriter<'_>) {
        releases(&self.sent, events);
    }
}
