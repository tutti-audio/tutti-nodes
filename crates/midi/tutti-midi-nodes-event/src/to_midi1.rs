//! [`ToMidi1`].

use tutti_buffers::Float;
use tutti_graph_node::{
    Declaration, EventInput, EventOutput, FixedRate, Io, Node, PrepareContext, PrepareError,
    Processor, RelativeRate,
};
use tutti_rt_metrics::SharedCounter;
use tutti_ump::translation::Translation;
use tutti_ump::{Message, Ump, byte_stream};
use tutti_units::Losses;

use crate::events::each_event;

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
/// The output declares four events for each event of the input. The node keeps nothing between
/// events, so it reports idle in every call.
///
/// ```
/// use tutti_midi_nodes_event::{ToMidi1, Translation};
///
/// let (_node, readings) = ToMidi1::new(Translation::Default);
/// assert_eq!(readings.untranslatable.get().total(), 0);
/// ```
#[derive(Debug)]
pub struct ToMidi1 {
    extremes: Translation,
    readings: ToMidi1Readings,
}

/// The counts of a [`ToMidi1`]. Each counts from when the node was made, and a clone reads the
/// same count.
#[derive(Clone, Debug)]
pub struct ToMidi1Readings {
    /// The messages that have no MIDI 1.0 form, and were not sent (`refused`).
    pub untranslatable: SharedCounter<Losses>,
    /// The packets the output refused.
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
            readings: readings.clone(),
        };
        (node, readings)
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
        let processor = ToMidi1Processor {
            input,
            output,
            extremes: self.extremes,
            readings: self.readings.clone(),
        };
        Ok((ports, Box::new(processor)))
    }
}

struct ToMidi1Processor {
    input: EventInput,
    output: EventOutput,
    extremes: Translation,
    readings: ToMidi1Readings,
}

impl<F: Float> Processor<F> for ToMidi1Processor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let extremes = self.extremes;
        let (mut untranslatable, mut refused) = (0, 0);
        each_event(io, self.input, self.output, |at, packet, out| {
            let mut send = |packet| refused += u64::from(out.push_at(at, packet).is_err());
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
}
