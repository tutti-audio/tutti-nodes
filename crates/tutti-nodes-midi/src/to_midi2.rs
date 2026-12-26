//! [`ToMidi2`].

use tutti_buffers::Float;
use tutti_graph_node::{
    Declaration, EventInput, EventOutput, EventWriter, FixedRate, Io, Node, PrepareContext,
    PrepareError, Processor, RelativeRate,
};
use tutti_midi_effects::SentNotes;
use tutti_rt_metrics::{SharedCounter, SharedCounterWriter, shared_counter};
use tutti_ump::midi1::channel_voice;
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_ump::translation::Translator;
use tutti_ump::{Address, Group, Message, Ump};
use tutti_units::{Losses, Samples, Seconds};

use crate::NOTES;
use crate::events::each_event;
use crate::sent::{keep_for, releases};
use tutti_param::Controls;

/// The Groups, and the channels of each.
const SIXTEEN: usize = 16;

/// The channels of every Group: each keeps at most one Data Entry back.
const CHANNELS: u32 = 256;

/// Translates MIDI 1.0 messages to MIDI 2.0, the finer version of MIDI.
///
/// This follows the Default Translation of M2-104 Appendix D.3 over a stream ([`Translator`]):
///
/// - The Control Changes of a Registered or Assignable Controller become one message.
/// - A Bank Select goes with the Program Change after it (D.3.3 and D.3.4).
/// - Every other packet passes as it is, except a MIDI 2.0 Control Change that the protocol ignores
///   (0, 6, 32, 38 and 98 to 101), which is dropped.
///
/// A Data Entry has two halves, the MSB (Control Change 6) and the LSB (38). The node keeps the
/// first back for the second. Some devices send no second half, so, as D.3.3 suggests, after the
/// node's timeout it sends what it has with an LSB of 0, at that frame. The timeout is at least one
/// frame.
///
/// It keeps the notes it sent, [`NOTES`] of them unless made
/// [`with_capacity`](Self::with_capacity), to end them when it is removed (see
/// [Removing a node](crate#removing-a-node)). A note it translated gets a MIDI 2.0 Note Off, and a
/// MIDI 1.0 Note On that passed gets a MIDI 1.0 one. A Note On past that many is not sent, and
/// counted with what the output refused. A Data Entry still kept back is not sent on removal.
///
/// # Ports
///
/// One event input and one event output. It has room for one event for each input event, and one
/// for each of the 256 channels, which may each have a Data Entry kept from before.
///
/// # Latency, tail and idle
///
/// No latency and no tail. It rests unless a timeout is running.
///
/// # Examples
///
/// A MIDI 1.0 Note On becomes a MIDI 2.0 one, two words long:
///
/// ```
/// use tutti_nodes_midi::ToMidi2;
/// use tutti_units::Seconds;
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
/// let (mut node, _readings) = ToMidi2::new(Seconds::new(0.1));
/// let pressed = Ump::masked([0x2090_3C7F, 0, 0, 0]); // MIDI 1.0: note 60, velocity 127
/// let heard = play(&mut node, &[pressed], 1)?;
/// assert_eq!(heard[0].1.words()[..2], [0x4090_3C00, 0xFFFF_0000]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct ToMidi2 {
    timeout: Seconds,
    capacity: usize,
    losses: SharedCounterWriter<Losses>,
}

/// The counts of a [`ToMidi2`]. A clone reads the same count.
#[derive(Clone, Debug, Controls)]
pub struct ToMidi2Readings {
    /// What was lost since the node was made.
    ///
    /// That is a Data Entry that a Reset All Controllers discarded, the packets the output refused,
    /// and the Note Ons past the node's capacity.
    #[controls(skip)]
    pub losses: SharedCounter<Losses>,
}

impl ToMidi2 {
    /// Creates a node that sends a Data Entry with no second half after `timeout`, and its counts.
    ///
    /// See [`ToMidi2`] for an example.
    #[must_use]
    pub fn new(timeout: Seconds) -> (Self, ToMidi2Readings) {
        let (losses_writer, losses) = shared_counter();
        let readings = ToMidi2Readings { losses };
        let node = Self {
            timeout,
            capacity: NOTES,
            losses: losses_writer,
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

impl<F: Float> Node<F> for ToMidi2 {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let input = ports.event_input();
        let kept =
            FixedRate::new(CHANNELS).ok_or_else(|| PrepareError::failed("no rate for 256"))?;
        let output = ports.event_output(RelativeRate::new(kept).with_term(input, 1));
        let sent = keep_for(&mut ports, self.capacity);
        // The cast saturates, and takes a NaN to 0.
        let timeout = (self.timeout.get() * cx.config().sample_rate().get()).round() as u64;
        let processor = ToMidi2Processor {
            input,
            output,
            translator: Box::new(Translator::new()),
            pending: Pending {
                due: [[None; SIXTEEN]; SIXTEEN],
                earliest: None,
                timeout: timeout.max(1),
            },
            sent,
            losses: self.losses.clone(),
            seen: Losses::ZERO,
        };
        Ok((ports, Box::new(processor)))
    }
}

/// The timeouts that are running, at the output frame each is due, by Group and channel.
struct Pending {
    due: [[Option<u64>; SIXTEEN]; SIXTEEN],
    /// No timeout is due before this frame; `None` when none runs.
    earliest: Option<u64>,
    timeout: u64,
}

impl Pending {
    /// Starts or ends the timeout of the channel of `packet`, which arrives at `frame`.
    fn follow(&mut self, packet: Ump, frame: u64) {
        let Ok(Message::Midi1ChannelVoice(
            address,
            channel_voice::Message::ControlChange { controller, .. },
        )) = packet.decode()
        else {
            return;
        };
        let due = &mut self.due[address.group.index()][address.channel.index()];
        if controller == ControllerNumber::DATA_ENTRY_MSB {
            let at = frame.saturating_add(self.timeout);
            *due = Some(at);
            self.earliest = Some(self.earliest.map_or(at, |earliest| earliest.min(at)));
        } else if matches!(
            controller,
            // What sends or discards the kept Data Entry itself.
            ControllerNumber::DATA_ENTRY_LSB
                | ControllerNumber::RPN_MSB
                | ControllerNumber::RPN_LSB
                | ControllerNumber::NRPN_MSB
                | ControllerNumber::NRPN_LSB
                | ControllerNumber::RESET_ALL_CONTROLLERS
        ) {
            *due = None;
        }
    }

    /// The channel whose timeout is due first, at or before `last`, which stops running.
    fn take(&mut self, last: u64) -> Option<(Address, u64)> {
        if self.earliest? > last {
            return None;
        }
        let mut first: Option<(u64, usize, usize)> = None;
        for (group, row) in self.due.iter().enumerate() {
            for (channel, due) in row.iter().enumerate() {
                if let Some(at) = *due
                    && first.is_none_or(|(earliest, ..)| at < earliest)
                {
                    first = Some((at, group, channel));
                }
            }
        }
        self.earliest = first.map(|(at, ..)| at);
        let (at, group, channel) = first.filter(|&(at, ..)| at <= last)?;
        self.due[group][channel] = None;
        let address = Address {
            group: Group::all().nth(group)?,
            channel: tutti_ump::midi1::MidiChannel::all().nth(channel)?,
        };
        Some((address, at))
    }
}

struct ToMidi2Processor {
    input: EventInput,
    output: EventOutput,
    translator: Box<Translator>,
    pending: Pending,
    sent: SentNotes,
    losses: SharedCounterWriter<Losses>,
    /// The translator's count as the handle has it.
    seen: Losses,
}

/// Sends what the timeouts due at or before the frame `last` keep back, each at its frame of the
/// block that starts at `start`. Returns how many the output refused.
fn flush_due(
    translator: &mut Translator,
    pending: &mut Pending,
    start: u64,
    last: u64,
    out: &mut EventWriter<'_>,
) -> u64 {
    let mut refused = 0;
    // Each turn stops one timeout.
    while let Some((address, at)) = pending.take(last) {
        if let Some(packet) = translator.flush_channel(address) {
            let offset = usize::try_from(at.saturating_sub(start)).unwrap_or(usize::MAX);
            refused += u64::from(out.push_at(Samples::new(offset), packet).is_err());
        }
    }
    refused
}

impl<F: Float> Processor<F> for ToMidi2Processor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let start = io.output_frame().get();
        let last = start + io.block_frames().get() as u64 - 1;
        let Self {
            translator,
            pending,
            sent,
            ..
        } = self;
        let mut refused = 0;
        each_event(io, self.input, self.output, |at, packet, out| {
            let frame = start + at.get() as u64;
            refused += flush_due(translator, pending, start, frame, out);
            pending.follow(packet, frame);
            if let Some(packet) = translator.push(packet) {
                let taken = sent.send(packet, |packet| out.push_at(at, packet).is_ok());
                refused += u64::from(!taken);
            }
        });
        refused += flush_due(
            translator,
            pending,
            start,
            last,
            &mut io.event_output(self.output),
        );
        let losses = self.translator.losses();
        if refused > 0 || losses != self.seen {
            let lost = Losses::lost(losses.lost - self.seen.lost);
            self.losses.add(lost + Losses::refused(refused));
            self.seen = losses;
        }
        if self.pending.earliest.is_none() {
            io.report_idle();
        }
    }

    fn end(&mut self, io: &mut Io<'_, '_, F>) {
        releases(&self.sent, &mut io.event_output(self.output));
    }

    fn release(&mut self, _: EventOutput, events: &mut EventWriter<'_>) {
        releases(&self.sent, events);
    }
}
