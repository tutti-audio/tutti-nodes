//! [`ClipPlayer`].

use arc_lend::Publisher;
use tutti_buffers::Float;
use tutti_graph_node::{
    Declaration, EventOutput, EventWriter, FixedRate, Io, Node, PrepareContext, PrepareError,
    Processor, RelativeRate,
};
use tutti_midi_effects::{Capacity, ClipTimeline, Counts};
use tutti_timeline::Transport;
use tutti_units::{Frame, Losses, Samples};

use crate::clock::stopped_transport;
use crate::readings::NoteReadings;
use crate::stepped::{releases, write};
use crate::{CLIP_EVENTS, NOTES};
use tutti_nodes_control::{Published, SyncedTransport};
use tutti_rt_metrics::SharedCounter;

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
/// [`other_rate`](ClipPlayerControls::other_rate) and not followed. While it is, the node does what it does at a stop:
/// it ends what it sounds, and it finds its place in the clip again when a transport at the graph's rate plays.
///
/// A transport change is exact only when it takes effect at least the graph's output latency after the next block; one
/// that takes effect sooner is heard from the node's next output frame, and a beat before that frame (the downbeat of a
/// Play included) is not given.
#[derive(Debug)]
pub struct ClipPlayer {
    transport: Publisher<Transport>,
    clip: Publisher<ClipTimeline>,
    tuning: Capacity,
    notes: usize,
    events: u32,
    readings: NoteReadings,
    other_rate: SharedCounter<Losses>,
}

/// The handle of a [`ClipPlayer`].
#[derive(Clone, Debug)]
pub struct ClipPlayerControls {
    /// The clip played. A publish allocates and frees: not for the audio thread.
    pub clip: Publisher<ClipTimeline>,
    /// What the node refused and sent late. A Note Off of a note that a seek or a loop wrap
    /// ended is among the unmatched ones.
    pub readings: NoteReadings,
    /// The publications of a transport at another rate than the graph's, which the node did not
    /// follow (`refused`): [`SyncedTransport`].
    pub other_rate: SharedCounter<Losses>,
}

impl ClipPlayer {
    /// A node that plays `clip` under what `transport` publishes, and its handle.
    #[must_use]
    pub fn new(transport: &Publisher<Transport>, clip: ClipTimeline) -> (Self, ClipPlayerControls) {
        let node = Self {
            transport: transport.clone(),
            clip: Publisher::new(clip),
            tuning: Capacity::DEFAULT,
            notes: NOTES,
            events: CLIP_EVENTS,
            readings: NoteReadings::new(),
            other_rate: SharedCounter::new(),
        };
        let controls = ClipPlayerControls {
            clip: node.clip.clone(),
            readings: node.readings.clone(),
            other_rate: node.other_rate.clone(),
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
            transport: SyncedTransport::new(&self.transport, self.other_rate.clone(), cx)
                .map_err(PrepareError::failed)?,
            stopped: Box::new(stopped_transport(cx)),
            clip: Published::new(&self.clip, cx),
            readings: self.readings.clone(),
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
        let end = Frame::new(start.get().saturating_add(io.block_frames().get() as u64));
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
            transport.read(|transport| {
                let transport = transport.unwrap_or(stopped);
                let mut out = io.event_output(*output);
                effect.process(clip, transport, start..end, write(&mut out, start));
                effect.is_idle(transport)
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

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        self.transport.written() || self.clip.written()
    }
}
