//! [`ClockOut`].

use tutti_buffers::Float;
use tutti_graph_node::{
    Declaration, EventOutput, EventWriter, FixedRate, Io, Node, PrepareContext, PrepareError,
    Processor, RelativeRate,
};
use tutti_midi_effects::ClockCounts;
use tutti_rt_metrics::{SharedCounter, SharedCounterWriter, shared_counter};
use tutti_ump::Group;
use tutti_units::{Frame, Losses, Samples};

use crate::clock::stopped_transport;
use crate::stepped::{final_call_rate, write};
use tutti_graph_transport::{SyncedTransport, TransportSource};
use tutti_param::Controls;
use tutti_timeline::Transport;

/// Sends the song's position to other devices as MIDI Beat Clock, so that they play in time.
///
/// *Beat Clock* is a tick 24 times each quarter note, with Start, Stop, Continue and Song Position
/// Pointer (where in the song). This is [`tutti_midi_effects::ClockOut`] as a node; see there for
/// what each change of the transport sends.
///
/// A Clock comes out on the frame of its place in the song. A node added while the transport plays
/// tells the receivers where it is and continues. If the graph's latency grows, the node skips past
/// frames it does not write; where a tick fell among them, the receivers are pointed at the song
/// again on the next quarter note.
///
/// While the transport is at another rate than the graph (see
/// [Following a transport](crate#following-a-transport)), it sends Stop, so no receiver runs on a
/// wrong clock, and tells them where to go on when a transport at the graph's rate plays.
///
/// When the node or its wire is removed while its receivers are told to play, they get a Stop: at
/// the first frame of the last block for a removed node, after the block's own messages for a
/// removed wire.
///
/// # Ports
///
/// No input and one event output. It has room for one event for each 64 frames of the largest
/// block, and eight more. That is enough for tempos up to 1875 beats a minute at 48 kHz; a message
/// past it is refused and counted.
///
/// # Latency, tail and idle
///
/// No latency. It rests while the transport is stopped.
///
/// # Examples
///
/// A playing transport sends ticks:
///
/// ```
/// use tutti_nodes_midi::ClockOut;
/// use tutti_ump::midi1::system::{Message as System, RealTime};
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
/// let (mut node, readings) = ClockOut::new(&session);
/// let heard = play(&mut node, &[], 1)?;
/// assert!(heard.iter().any(|(_, packet)| matches!(
///     packet.decode(),
///     Ok(Message::System(_, System::RealTime(RealTime::TimingClock)))
/// )));
/// assert_eq!(readings.losses(), Default::default());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct ClockOut {
    transport: TransportSource,
    group: Group,
    counters: ClockOutCounters,
}

/// The counts of a [`ClockOut`]. Each counts from when the node was made, and a clone reads the
/// same count.
#[derive(Clone, Debug, Controls)]
pub struct ClockOutReadings {
    #[controls(skip)]
    messages: SharedCounter<Losses>,
    #[controls(skip)]
    unplaced: SharedCounter<Losses>,
    #[controls(skip)]
    transport_losses: SharedCounter<Losses>,
}

impl ClockOutReadings {
    /// Returns what the node did not send or follow.
    ///
    /// # Examples
    ///
    /// See [`ClockOut`](crate::ClockOut#examples).
    #[must_use]
    pub fn losses(&self) -> ClockOutLosses {
        ClockOutLosses {
            messages: self.messages.get(),
            unplaced: self.unplaced.get(),
            transport: self.transport_losses.get(),
        }
    }
}

/// What a [`ClockOut`] did not send or follow.
///
/// Each count is from when the node was made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ClockOutLosses {
    /// The messages the output refused: [`ClockCounts::refused`].
    pub messages: Losses,
    /// The starts of playback that no Song Position Pointer can reach: [`ClockCounts::unplaced`].
    pub unplaced: Losses,
    /// Transport changes the node did not follow.
    ///
    /// As for [`SyncedNoteLosses`](crate::SyncedNoteLosses::transport).
    pub transport: Losses,
}

/// What the node adds to: the writers behind a [`ClockOutReadings`].
#[derive(Clone, Debug)]
struct ClockOutCounters {
    messages: SharedCounterWriter<Losses>,
    unplaced: SharedCounterWriter<Losses>,
    transport_losses: SharedCounterWriter<Losses>,
}

impl ClockOut {
    /// Creates a node that sends what `transport` publishes, on the first Group, and its counts.
    ///
    /// See [`ClockOut`] for an example.
    #[must_use]
    pub fn new(transport: impl Into<TransportSource>) -> (Self, ClockOutReadings) {
        let (messages_writer, messages) = shared_counter();
        let (unplaced_writer, unplaced) = shared_counter();
        let (transport_losses_writer, transport_losses) = shared_counter();
        let counters = ClockOutCounters {
            messages: messages_writer,
            unplaced: unplaced_writer,
            transport_losses: transport_losses_writer,
        };
        let readings = ClockOutReadings {
            messages,
            unplaced,
            transport_losses,
        };
        let node = Self {
            transport: transport.into(),
            group: Group::MIN,
            counters,
        };
        (node, readings)
    }

    /// Returns the node sending on `group`, instead of the first Group.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_midi::ClockOut;
    /// use tutti_ump::Group;
    /// use tutti_units::{Frame, Samples};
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
    /// let (node, _readings) = ClockOut::new(&session);
    /// let node = node.with_group(Group::new(1).unwrap());
    /// ```
    #[must_use]
    pub fn with_group(mut self, group: Group) -> Self {
        self.group = group;
        self
    }
}

impl<F: Float> Node<F> for ClockOut {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let block = Samples::new(cx.config().max_block().get());
        let events = tutti_midi_effects::ClockOut::max_output(block);
        let rate = u32::try_from(events)
            .ok()
            .and_then(FixedRate::new)
            .unwrap_or(FixedRate::MAX);
        let mut ports = Declaration::new();
        let output = ports.event_output(RelativeRate::new(rate));
        // One Stop, over a removed wire and at the end.
        ports.set_final_call(final_call_rate(tutti_midi_effects::ClockOut::max_releases()));
        let processor = ClockOutProcessor {
            output,
            effect: tutti_midi_effects::ClockOut::new(self.group),
            transport: SyncedTransport::new(
                &self.transport,
                self.counters.transport_losses.clone(),
                cx,
            )
            .map_err(PrepareError::failed)?,
            stopped: Box::new(stopped_transport(cx)),
            counters: self.counters.clone(),
            seen: ClockCounts::default(),
        };
        Ok((ports, Box::new(processor)))
    }
}

struct ClockOutProcessor {
    output: EventOutput,
    effect: tutti_midi_effects::ClockOut,
    transport: SyncedTransport,
    /// What the effect reads while the transport is at another rate than the graph's.
    stopped: Box<Transport>,
    counters: ClockOutCounters,
    seen: ClockCounts,
}

impl<F: Float> Processor<F> for ClockOutProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let start = io.output_frame();
        let block = start..start + io.block_frames();
        let effect = &mut self.effect;
        let output = self.output;
        let stopped = &self.stopped;
        let idle = self.transport.read(block.clone(), |transport| {
            let transport = transport.unwrap_or(stopped);
            let mut out = io.event_output(output);
            for (span, transport) in transport.spans(block.clone()) {
                effect.process(transport, span, write(&mut out, start));
            }
            effect.is_idle(transport.at(block.end))
        });
        let now = self.effect.counts();
        if now != self.seen {
            self.counters
                .messages
                .add(now.refused.saturating_sub(self.seen.refused));
            self.counters
                .unplaced
                .add(now.unplaced.saturating_sub(self.seen.unplaced));
            self.seen = now;
        }
        if idle {
            io.report_idle();
        }
    }

    fn end(&mut self, io: &mut Io<'_, '_, F>) {
        let mut out = io.event_output(self.output);
        stop(&self.effect, &mut out);
    }

    fn release(&mut self, _: EventOutput, events: &mut EventWriter<'_>) {
        stop(&self.effect, events);
    }

    fn wakes(&mut self, first: Frame, frames: Samples) -> bool {
        self.transport.wakes(first, frames)
    }
}

/// Writes the Stop the receivers of `effect` need, if they need one, into the output of a removed
/// node or into a removed wire.
fn stop(effect: &tutti_midi_effects::ClockOut, out: &mut EventWriter<'_>) {
    if let Some(stop) = effect.final_stop() {
        // A final call has room for it.
        let _ = out.push_at(Samples::ZERO, stop);
    }
}
