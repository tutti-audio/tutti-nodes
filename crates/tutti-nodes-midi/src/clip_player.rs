//! [`ClipPlayer`].

use arc_lend::Publisher;
use tutti_buffers::Float;
use tutti_graph_node::{
    Declaration, EventOutput, EventWriter, FixedRate, Io, Node, PrepareContext, PrepareError,
    Processor, RelativeRate,
};
use tutti_midi_effects::{Capacity, ClipTimeline, Counts};
use tutti_param::Controls;
use tutti_units::{Frame, Losses, Samples};

use crate::clock::stopped_transport;
use crate::readings::NoteReadings;
use crate::stepped::{releases, write};
use crate::{CLIP_EVENTS, NOTES};
use tutti_nodes_control::{Published, SyncedTransport, TransportSource};
use tutti_rt_metrics::SharedCounter;
use tutti_timeline::Transport;

/// Plays a clip of events placed in beats under the published transport:
/// [`tutti_midi_effects::ClipPlayer`], whose documentation states what an event, a seek, a loop
/// wrap, another clip and a stop send.
///
/// The node has no input and one event output, whose events are on the frames their beats come
/// out at. A clip published in place of the one playing is swapped whole at the start of the next
/// call.
///
/// The output declares [`CLIP_EVENTS`] events for each largest block, or what
/// [`with_events`](Self::with_events) says; what a block has past that is refused and counted, a
/// Note Off kept and sent later. The node reports idle while the transport is stopped and nothing
/// is to be returned.
///
/// ```
/// use tutti_nodes_midi::tutti_midi_file::clip::Timeline;
/// use tutti_nodes_midi::tutti_timeline::Transport;
/// use tutti_nodes_midi::{ClipTimeline, ClipPlayer, Publisher};
/// use tutti_tempo::TempoMap;
/// use tutti_ump::Ump;
/// use tutti_units::{Beat, Bpm, SampleRate, Samples};
///
/// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// let session = Publisher::new(Transport::new(
///     tempo,
///     Default::default(),
///     SampleRate::HZ_48000,
///     Samples::new(512),
/// ));
/// let on = Ump::masked([0x2090_3C64, 0, 0, 0]);
/// let mut timeline = Timeline::default();
/// timeline.packets = vec![(Beat::ZERO, on)];
/// let clip = ClipTimeline::try_from(&timeline)?;
/// let (_node, controls) = ClipPlayer::new(&session, clip);
/// controls.clip.publish(ClipTimeline::default());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # The transport's rate
///
/// `prepare` refuses a transport that counts frames at another rate than the graph's
/// ([`TransportRateError`](crate::TransportRateError)), and one published later is counted in
/// [`transport_losses`](ClipPlayerReadings::transport_losses) and not followed. While it is, the
/// node does what it does at a stop: it ends what it sounds, and it finds its place in the clip
/// again when a transport at the graph's rate plays.
///
/// Each change queued on the transport ([`Transport::next_change`]) is followed on its frame. One
/// published after the node rendered that frame is followed from the next one, a beat between them
/// not given, and is counted in [`transport_losses`](ClipPlayerReadings::transport_losses) as lost.
/// So an app gives [`Machine::command`](tutti_timeline::Machine::command) the first frame no node
/// has rendered: the frames rendered, and the graph's output latency after them.
#[derive(Debug)]
pub struct ClipPlayer {
    transport: TransportSource,
    clip: Publisher<ClipTimeline>,
    tuning: Capacity,
    notes: usize,
    events: u32,
    readings: ClipPlayerReadings,
}

/// What an app reads of a [`ClipPlayer`]. A clone reads the same counts, each from when the node
/// was made.
#[derive(Clone, Debug)]
pub struct ClipPlayerReadings {
    /// What the node refused and sent late. A Note Off of a note that a seek or a loop wrap
    /// ended is among the unmatched ones.
    pub notes: NoteReadings,
    /// The transport changes published after the node rendered their frame (`lost`), and the
    /// publications at another rate than the graph's, which the node did not follow
    /// (`refused`): [`SyncedTransport`].
    pub transport_losses: SharedCounter<Losses>,
}

/// The handle of a [`ClipPlayer`].
#[derive(Clone, Debug, Controls)]
pub struct ClipPlayerControls {
    /// The clip played. A publish allocates and frees: not for the audio thread.
    #[controls(skip)]
    pub clip: Publisher<ClipTimeline>,
    /// What the app reads of the node.
    #[controls(skip)]
    pub readings: ClipPlayerReadings,
}

impl ClipPlayer {
    /// A node that plays `clip` under what `transport` publishes, and its handle.
    #[must_use]
    pub fn new(
        transport: impl Into<TransportSource>,
        clip: ClipTimeline,
    ) -> (Self, ClipPlayerControls) {
        let node = Self {
            transport: transport.into(),
            clip: Publisher::new(clip),
            tuning: Capacity::DEFAULT,
            notes: NOTES,
            events: CLIP_EVENTS,
            readings: ClipPlayerReadings {
                notes: NoteReadings::new(),
                transport_losses: SharedCounter::new(),
            },
        };
        let controls = ClipPlayerControls {
            clip: node.clip.clone(),
            readings: node.readings.clone(),
        };
        (node, controls)
    }

    /// The node with room for `tuning`'s tuning programs in the receiver that reads its chases
    /// (one bank of 128 without this). What the room costs is
    /// [`tutti_midi_effects::ClipPlayer::with_tuning`]'s.
    #[must_use]
    pub fn with_tuning(mut self, tuning: Capacity) -> Self {
        self.tuning = tuning;
        self
    }

    /// The node keeping at most `notes` notes sounding ([`NOTES`] without this).
    #[must_use]
    pub fn with_capacity(mut self, notes: usize) -> Self {
        self.notes = notes;
        self
    }

    /// The node declaring `events` events for each largest block ([`CLIP_EVENTS`] without this).
    #[must_use]
    pub fn with_events(mut self, events: u32) -> Self {
        self.events = events;
        self
    }
}

impl<F: Float> Node<F> for ClipPlayer {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = FixedRate::new(self.events).unwrap_or(FixedRate::MAX);
        let mut ports = Declaration::new();
        let output = ports.event_output(RelativeRate::new(rate));
        let mut effect = tutti_midi_effects::ClipPlayer::new(self.notes);
        // The receiver is made with the default's room.
        if self.tuning != Capacity::DEFAULT {
            effect = effect.with_tuning(self.tuning);
        }
        ports.set_final_call(releases(effect.max_releases()));
        let processor = ClipPlayerProcessor {
            output,
            effect,
            transport: SyncedTransport::new(
                &self.transport,
                self.readings.transport_losses.clone(),
                cx,
            )
            .map_err(PrepareError::failed)?,
            stopped: Box::new(stopped_transport(cx)),
            clip: Published::new(&self.clip, cx),
            readings: self.readings.notes.clone(),
            seen: Counts::default(),
        };
        Ok((ports, Box::new(processor)))
    }
}

struct ClipPlayerProcessor {
    output: EventOutput,
    effect: tutti_midi_effects::ClipPlayer,
    transport: SyncedTransport,
    /// What the effect reads while the transport is at another rate than the graph's.
    stopped: Box<Transport>,
    clip: Published<ClipTimeline>,
    readings: NoteReadings,
    seen: Counts,
}

impl<F: Float> Processor<F> for ClipPlayerProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let start = io.output_frame();
        let block = start..start + io.block_frames();
        let Self {
            output,
            effect,
            transport,
            stopped,
            clip,
            ..
        } = self;
        if clip.written() {
            effect.clip_replaced();
        }
        let idle = clip.read(|clip| {
            transport.read(block.clone(), |transport| {
                let transport = transport.unwrap_or(stopped);
                let mut out = io.event_output(*output);
                for (span, transport) in transport.spans(block.clone()) {
                    effect.process(clip, transport, span, write(&mut out, start));
                }
                effect.is_idle(transport.at(block.end))
            })
        });
        self.readings.add(self.effect.counts(), &mut self.seen);
        if idle {
            io.report_idle();
        }
    }

    fn end(&mut self, io: &mut Io<'_, '_, F>) {
        let mut out = io.event_output(self.output);
        self.effect
            .releases(|packet| out.push_at(Samples::ZERO, packet).is_ok());
    }

    fn release(&mut self, _: EventOutput, events: &mut EventWriter<'_>) {
        self.effect
            .releases(|packet| events.push_at(Samples::ZERO, packet).is_ok());
    }

    fn wakes(&mut self, first: Frame, frames: Samples) -> bool {
        self.transport.wakes(first, frames) || self.clip.written()
    }
}
