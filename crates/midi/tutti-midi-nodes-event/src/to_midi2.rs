//! [`ToMidi2`].

use tutti_buffers::Float;
use tutti_graph_node::{
    Declaration, EventInput, EventOutput, EventWriter, FixedRate, Io, Node, PrepareContext,
    PrepareError, Processor, RelativeRate,
};
use tutti_rt_metrics::SharedCounter;
use tutti_ump::midi1::channel_voice;
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_ump::translation::Translator;
use tutti_ump::{Address, Group, Message, Ump};
use tutti_units::{Losses, Samples, Seconds};

use crate::events::each_event;

/// The Groups, and the channels of each.
const SIXTEEN: usize = 16;

/// The channels of every Group: each keeps at most one Data Entry back.
const CHANNELS: u32 = 256;

/// Translates the MIDI 1.0 channel voice messages of its event input to the MIDI 2.0 Protocol, by
/// the Default Translation of M2-104 Appendix D.3 over a stream
/// ([`Translator`]).
///
/// The ports are one event input and one event output. The Control Changes of a Registered or
/// Assignable Controller become one message, and a Bank Select goes with the Program Change after
/// it (D.3.3 and D.3.4). Every other packet passes as it is, but for a MIDI 2.0 Control Change the
/// Protocol ignores (CC 0, 6, 32, 38 and 98 to 101): it is not passed on.
///
/// A Data Entry MSB (CC 6) is kept back for its LSB (CC 38). Some devices send none, so, as D.3.3
/// suggests, the node sends what is still kept the node's timeout after the CC 6, at that output
/// frame, with an LSB of 0. The timeout is at least one frame.
///
/// The output declares one event for each event of the input and one for each of the 256 channels,
/// which may each have a Data Entry kept from before. The node reports idle unless a timeout is
/// running.
///
/// ```
/// use tutti_midi_nodes_event::ToMidi2;
/// use tutti_units::Seconds;
///
/// let (_node, losses) = ToMidi2::new(Seconds::new(0.1));
/// assert_eq!(losses.get().total(), 0);
/// ```
#[derive(Debug)]
pub struct ToMidi2 {
    timeout: Seconds,
    losses: SharedCounter<Losses>,
}

impl ToMidi2 {
    /// A node that sends a Data Entry MSB with no LSB after `timeout`, and its count of what was
    /// lost: a Data Entry a Reset All Controllers discarded, and the packets the output refused.
    #[must_use]
    pub fn new(timeout: Seconds) -> (Self, SharedCounter<Losses>) {
        let losses = SharedCounter::new();
        let node = Self {
            timeout,
            losses: losses.clone(),
        };
        (node, losses)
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
    losses: SharedCounter<Losses>,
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
            ..
        } = self;
        let mut refused = 0;
        each_event(io, self.input, self.output, |at, packet, out| {
            let frame = start + at.get() as u64;
            refused += flush_due(translator, pending, start, frame, out);
            pending.follow(packet, frame);
            if let Some(packet) = translator.push(packet) {
                refused += u64::from(out.push_at(at, packet).is_err());
            }
        });
        refused += flush_due(
            translator,
            pending,
            start,
            last,
            &mut io.event_output(self.output),
        );
        let dropped = self.translator.dropped();
        if refused > 0 || dropped != self.seen {
            let lost = Losses::lost(dropped.lost - self.seen.lost);
            self.losses.add(lost + Losses::refused(refused));
            self.seen = dropped;
        }
        if self.pending.earliest.is_none() {
            io.report_idle();
        }
    }
}
