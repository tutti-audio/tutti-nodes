//! [`ToMidi1`].

use tutti_buffers::Float;
use tutti_graph_node::{
    Declaration, EventInput, EventOutput, EventWriter, FixedRate, Io, Node, PrepareContext,
    PrepareError, Processor, RelativeRate,
};
use tutti_rt_metrics::{SharedCounter, SharedCounterWriter, shared_counter};
use tutti_ump::sender::Record;
use tutti_ump::translation::Translation;
use tutti_ump::{Message, Midi1Messages, Ump};
use tutti_units::Losses;

use crate::NOTES;
use crate::events::each_event;
use crate::sent::{keep_for, write_releases};
use tutti_param::Controls;

/// Translates MIDI 2.0 messages to MIDI 1.0, for gear that only speaks the older version.
///
/// *MIDI 2.0* carries finer values than *MIDI 1.0*, the protocol nearly every device speaks. This
/// follows the Default Translation of M2-104 Appendix D.2 and M2-115
/// ([`Message::to_midi1`](tutti_ump::Message::to_midi1)). Each MIDI 2.0 channel message becomes
/// MIDI 1.0 packets on its Group, at its frame:
///
/// - A Note On velocity never becomes 0, which would mean Note Off (D.2.1), and an attribute is not
///   written.
/// - A Registered or Assignable Controller becomes four Control Changes (D.2.3), and a Program
///   Change with a bank becomes three messages (D.2.4).
/// - A message with no MIDI 1.0 form is not sent, and is counted (D.2.8): the per-note controllers,
///   Per-Note Pitch Bend and Per-Note Management, and the relative controllers.
///
/// Every other packet passes as it is.
///
/// It keeps the notes it sent, [`NOTES`] of them unless made
/// [`with_capacity`](Self::with_capacity), to end them when it is removed (see
/// [Removing a node](crate#removing-a-node)). A note it translated gets a MIDI 1.0 Note Off, and a
/// MIDI 2.0 Note On that passed gets a MIDI 2.0 one. A Note On past that many is not sent, and
/// counted with what the output refused.
///
/// # Ports
///
/// One event input and one event output, with room for five events for each input event.
///
/// # Latency, tail and idle
///
/// No latency and no tail. It always rests.
///
/// # Examples
///
/// A MIDI 2.0 Note On becomes a MIDI 1.0 one, one word long:
///
/// ```
/// use tutti_nodes_midi::{ToMidi1, Translation};
/// # use tutti_graph_node::{Alignment, Arrival, Node, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_ump::midi1::{MidiChannel, channel_voice::NoteNumber};
/// # use tutti_ump::midi2::{ChannelVoice, Velocity};
/// # use tutti_ump::{Message, Ump};
/// # use tutti_units::{Frame, Samples};
/// # let packet = |message| Ump::from(Message::midi2(MidiChannel::MIN, message));
/// # let note_on = |key| packet(ChannelVoice::note_on(NoteNumber::new(key).unwrap(), Velocity::MAX));
/// # let note_off = |key| packet(ChannelVoice::note_off(NoteNumber::new(key).unwrap(), Velocity::MAX));
/// # let started = |heard: &[(u64, Ump)]| -> Vec<(u64, u8)> {
/// #     heard.iter()
/// #         .filter_map(|(frame, p)| Some((*frame, p.decode().ok()?.started_note()?.1.get())))
/// #         .collect()
/// # };
/// # // Runs the node alone for `blocks` blocks of the largest size, sends `input` at frame 0 and
/// # // returns what came out, each packet with its frame.
/// # fn play(node: &mut impl Node<f32>, input: &[Ump], blocks: u64) -> Result<Vec<(u64, Ump)>, Box<dyn std::error::Error>> {
/// #     let config = RenderConfig::default();
/// #     let frames = Samples::new(config.max_block().get());
/// #     let mut rig = NodeRig::prepare(node, config)?;
/// #     let inputs = rig.declaration().event_inputs().indices::<1>().ok();
/// #     let [output] = rig.declaration().event_outputs().indices()?;
/// #     let mut heard = Vec::new();
/// #     for block in 0..blocks {
/// #         if let Some([port]) = inputs {
/// #             rig.event_input_mut(port).clear();
/// #             for &value in input.iter().filter(|_| block == 0) {
/// #                 let at = tutti_events::Timed { offset: Samples::ZERO, value };
/// #                 rig.event_input_mut(port).events_mut(frames).push(at)?;
/// #             }
/// #         }
/// #         let first = block * frames.get() as u64;
/// #         rig.run(frames, OutputFrame::new(Frame::new(first), Alignment::ZERO, Arrival::ZERO))?;
/// #         for event in rig.event_output(output).events(frames).iter() {
/// #             heard.push((first + event.offset.get() as u64, *event.value));
/// #         }
/// #     }
/// #     Ok(heard)
/// # }
///
/// let (mut node, readings) = ToMidi1::new(Translation::Default);
/// let heard = play(&mut node, &[note_on(60)], 1)?;
/// assert_eq!(heard[0].1.words()[0], 0x2090_3C7F); // note 60, velocity 127
/// assert_eq!(readings.losses(), Default::default());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct ToMidi1 {
    extremes: Translation,
    capacity: usize,
    counters: ToMidi1Counters,
}

/// The counts of a [`ToMidi1`]. Each counts from when the node was made, and a clone reads the same
/// count.
#[derive(Clone, Debug, Controls)]
pub struct ToMidi1Readings {
    #[controls(skip)]
    untranslatable: SharedCounter<Losses>,
    #[controls(skip)]
    messages: SharedCounter<Losses>,
}

impl ToMidi1Readings {
    /// Returns what the node did not send.
    ///
    /// # Examples
    ///
    /// See [`ToMidi1`](crate::ToMidi1#examples).
    #[must_use]
    pub fn losses(&self) -> ToMidi1Losses {
        ToMidi1Losses {
            messages: self.messages.get(),
            untranslatable: self.untranslatable.get(),
        }
    }
}

/// What a [`ToMidi1`] did not send.
///
/// Each count is from when the node was made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ToMidi1Losses {
    /// The packets the output refused, and the Note Ons past the node's capacity.
    pub messages: Losses,
    /// The messages that have no MIDI 1.0 form, and were not sent.
    pub untranslatable: Losses,
}

/// What the node adds to: the writers behind a [`ToMidi1Readings`].
#[derive(Clone, Debug)]
struct ToMidi1Counters {
    untranslatable: SharedCounterWriter<Losses>,
    messages: SharedCounterWriter<Losses>,
}

impl ToMidi1 {
    /// Creates a node that writes the smallest and largest MIDI 1.0 values as `extremes` says
    /// (M2-104 Appendix D.1.5), and its counts.
    ///
    /// See [`ToMidi1`] for an example.
    #[must_use]
    pub fn new(extremes: Translation) -> (Self, ToMidi1Readings) {
        let (untranslatable_writer, untranslatable) = shared_counter();
        let (messages_writer, messages) = shared_counter();
        let counters = ToMidi1Counters {
            untranslatable: untranslatable_writer,
            messages: messages_writer,
        };
        let readings = ToMidi1Readings {
            untranslatable,
            messages,
        };
        let node = Self {
            extremes,
            capacity: NOTES,
            counters,
        };
        (node, readings)
    }

    /// Returns the node keeping `notes` notes it sent, instead of [`NOTES`].
    ///
    /// See [`Transpose::with_capacity`](crate::Transpose::with_capacity) for an example.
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
        let rate = RelativeRate::new(FixedRate::ZERO).with_term(input, Midi1Messages::MAX as u32);
        let output = ports.event_output(rate);
        let sent = keep_for(&mut ports, self.capacity);
        let processor = ToMidi1Processor {
            input,
            output,
            extremes: self.extremes,
            sent,
            counters: self.counters.clone(),
        };
        Ok((ports, Box::new(processor)))
    }
}

struct ToMidi1Processor {
    input: EventInput,
    output: EventOutput,
    extremes: Translation,
    sent: Record,
    counters: ToMidi1Counters,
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
                Ok(message @ Message::Midi2ChannelVoice(..)) => {
                    match message.to_midi1_messages(extremes) {
                        Ok(messages) => messages.for_each(|message| send(Ump::from(message))),
                        Err(_) => untranslatable += 1,
                    }
                }
                _ => send(packet),
            }
        });
        if untranslatable > 0 {
            self.counters
                .untranslatable
                .add(Losses::refused(untranslatable));
        }
        if refused > 0 {
            self.counters.messages.add(Losses::refused(refused));
        }
        io.report_idle();
    }

    fn end(&mut self, io: &mut Io<'_, '_, F>) {
        write_releases(&self.sent, &mut io.event_output(self.output));
    }

    fn release(&mut self, _: EventOutput, events: &mut EventWriter<'_>) {
        write_releases(&self.sent, events);
    }
}
