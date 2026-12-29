//! [`MtcOut`].

use tutti_buffers::Float;
use tutti_graph_node::{
    Declaration, EventOutput, EventWriter, FixedRate, Io, Node, PrepareContext, PrepareError,
    Processor, RelativeRate,
};
use tutti_midi_effects::MtcCounts;
use tutti_midi_effects::tutti_universal_sysex::mtc::TimeCode;
use tutti_rt_metrics::{SharedCounter, SharedCounterWriter, shared_counter};
use tutti_ump::Group;
use tutti_units::{Frame, Losses, Samples};

use crate::clock::stopped_transport;
use crate::stepped::{final_call_rate, write};
use tutti_graph_transport::{SyncedTransport, TransportSource};
use tutti_param::Controls;
use tutti_timeline::Transport;

/// Sends the song's time to other devices as MIDI Time Code, so that they play or record in step.
///
/// *Time code* counts hours, minutes, seconds and frames of film or video. It goes out as Quarter
/// Frame messages (a quarter of a time code frame each) and Full Messages (a whole position at
/// once). This is [`tutti_midi_effects::MtcOut`] as a node; see there for what each change of the
/// transport sends.
///
/// The time code at beat 0 is `origin`, which also sets the frame rate. A node added while the
/// transport plays sends a Full Message of where it is, and Quarter Frames from the next cycle.
///
/// Do not send time code from a transport that follows an outside source: its tempo map is the
/// song's at another speed, so its seconds are not the song's. To pass time code on, pass on what
/// you receive.
///
/// While the transport is at another rate than the graph (see
/// [Following a transport](crate#following-a-transport)), the node does what it does at a stop, and
/// says anew where the transport is when one at the graph's rate plays.
///
/// When the node or its wire is removed while its receivers were told that time runs, they get a
/// NAK (the message that says it stopped), after the rest of a Full Message part way sent.
///
/// # Ports
///
/// No input and one event output. It has room for one event for each 64 frames of the largest
/// block, and eight more. Quarter Frames come at most 120 a second; a message past the room is
/// refused and counted.
///
/// # Latency, tail and idle
///
/// No latency. It rests while the transport is stopped and nothing is left to send.
///
/// # Examples
///
/// A node added while the transport plays first sends where it is, as a Full Message:
///
/// ```
/// use tutti_nodes_midi::MtcOut;
/// use tutti_nodes_midi::tutti_universal_sysex::mtc::{Labels, Rate, TimeCode};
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
/// # use tutti_nodes_midi::TransportPublisher;
/// # use tutti_nodes_midi::tutti_timeline::{Playback, Transport};
/// # use tutti_tempo::TempoMap;
/// # use tutti_units::{Beat, Bpm, SampleRate};
/// // A transport at 120 beats a minute, playing from beat 0.
/// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// let transport = Transport::new(tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512))
///     .with_playback(Playback::Playing { since: Frame::ZERO, from: Beat::ZERO })
///     .unwrap();
/// let session = TransportPublisher::new(transport);
///
/// // Beat 0 is one hour.
/// let labels = Labels { hours: 1, minutes: 0, seconds: 0, frames: 0 };
/// let origin = TimeCode::new(Rate::Fps25, labels).unwrap();
/// let (mut node, readings) = MtcOut::new(&session, origin);
/// let heard = play(&mut node, &[], 1)?;
/// assert!(matches!(heard[0].1.decode(), Ok(Message::SysEx7(..))));
/// assert_eq!(readings.losses(), Default::default());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct MtcOut {
    transport: TransportSource,
    origin: TimeCode,
    group: Group,
    counters: MtcOutCounters,
}

/// The counts of an [`MtcOut`]. Each counts from when the node was made, and a clone reads the same
/// count.
#[derive(Clone, Debug, Controls)]
pub struct MtcOutReadings {
    #[controls(skip)]
    messages: SharedCounter<Losses>,
    #[controls(skip)]
    transport_losses: SharedCounter<Losses>,
}

impl MtcOutReadings {
    /// Returns what the node did not send or follow.
    ///
    /// # Examples
    ///
    /// See [`MtcOut`](crate::MtcOut#examples).
    #[must_use]
    pub fn losses(&self) -> MtcOutLosses {
        MtcOutLosses {
            messages: self.messages.get(),
            transport: self.transport_losses.get(),
        }
    }
}

/// What an [`MtcOut`] did not send or follow.
///
/// Each count is from when the node was made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct MtcOutLosses {
    /// The messages the output refused: [`MtcCounts::refused`].
    pub messages: Losses,
    /// Transport changes the node did not follow.
    ///
    /// As for [`SyncedNoteLosses`](crate::SyncedNoteLosses::transport).
    pub transport: Losses,
}

/// What the node adds to: the writers behind a [`MtcOutReadings`].
#[derive(Clone, Debug)]
struct MtcOutCounters {
    messages: SharedCounterWriter<Losses>,
    transport_losses: SharedCounterWriter<Losses>,
}

impl MtcOut {
    /// Creates a node that sends the time code of what `transport` publishes, on the first Group.
    ///
    /// `origin` is the time code at beat 0. The counts come with the node.
    ///
    /// See [`MtcOut`] for an example.
    #[must_use]
    pub fn new(transport: impl Into<TransportSource>, origin: TimeCode) -> (Self, MtcOutReadings) {
        let (messages_writer, messages) = shared_counter();
        let (transport_losses_writer, transport_losses) = shared_counter();
        let counters = MtcOutCounters {
            messages: messages_writer,
            transport_losses: transport_losses_writer,
        };
        let readings = MtcOutReadings {
            messages,
            transport_losses,
        };
        let node = Self {
            transport: transport.into(),
            origin,
            group: Group::MIN,
            counters,
        };
        (node, readings)
    }

    /// Returns the node sending on `group`, instead of the first Group.
    ///
    /// See [`ClockOut::with_group`](crate::ClockOut::with_group) for an example.
    #[must_use]
    pub fn with_group(mut self, group: Group) -> Self {
        self.group = group;
        self
    }
}

impl<F: Float> Node<F> for MtcOut {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let block = Samples::new(cx.config().max_block().get());
        let events = tutti_midi_effects::MtcOut::max_output(block);
        let rate = u32::try_from(events)
            .ok()
            .and_then(FixedRate::new)
            .unwrap_or(FixedRate::MAX);
        let mut ports = Declaration::new();
        let output = ports.event_output(RelativeRate::new(rate));
        ports.set_final_call(final_call_rate(tutti_midi_effects::MtcOut::max_releases()));
        let processor = MtcOutProcessor {
            output,
            effect: tutti_midi_effects::MtcOut::new(self.group, self.origin),
            transport: SyncedTransport::new(
                &self.transport,
                self.counters.transport_losses.clone(),
                cx,
            )
            .map_err(PrepareError::failed)?,
            stopped: Box::new(stopped_transport(cx)),
            counters: self.counters.clone(),
            seen: MtcCounts::default(),
        };
        Ok((ports, Box::new(processor)))
    }
}

struct MtcOutProcessor {
    output: EventOutput,
    effect: tutti_midi_effects::MtcOut,
    transport: SyncedTransport,
    /// What the effect is idle by while the transport is at another rate than the graph's.
    stopped: Box<Transport>,
    counters: MtcOutCounters,
    seen: MtcCounts,
}

impl<F: Float> Processor<F> for MtcOutProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let start = io.output_frame();
        let block = start..start + io.block_frames();
        let effect = &mut self.effect;
        let output = self.output;
        let stopped = &self.stopped;
        let idle = self.transport.read(block.clone(), |transport| {
            let mut out = io.event_output(output);
            match transport {
                Some(transport) => {
                    for (span, transport) in transport.spans(block.clone()) {
                        effect.process(transport, span, write(&mut out, start));
                    }
                    effect.is_idle(transport.at(block.end))
                }
                None => {
                    effect.halt(start, write(&mut out, start));
                    effect.is_idle(stopped)
                }
            }
        });
        let now = self.effect.counts();
        if now != self.seen {
            self.counters
                .messages
                .add(Losses::refused(now.refused - self.seen.refused));
            self.seen = now;
        }
        if idle {
            io.report_idle();
        }
    }

    fn end(&mut self, io: &mut Io<'_, '_, F>) {
        let mut out = io.event_output(self.output);
        last(&self.effect, &mut out);
    }

    fn release(&mut self, _: EventOutput, events: &mut EventWriter<'_>) {
        last(&self.effect, events);
    }

    fn wakes(&mut self, first: Frame, frames: Samples) -> bool {
        self.transport.wakes(first, frames)
    }
}

/// Writes what ends what the receivers of `effect` were told, into the output of a removed node
/// or into a removed wire.
fn last(effect: &tutti_midi_effects::MtcOut, out: &mut EventWriter<'_>) {
    effect.final_messages(|packet| {
        // A final call has room for it.
        let _ = out.push_at(Samples::ZERO, packet);
    });
}
