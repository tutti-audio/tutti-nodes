//! [`MtcOut`].

use arc_lend::Publisher;
use tutti_buffers::Float;
use tutti_graph_node::{
    Declaration, EventOutput, EventWriter, FixedRate, Io, Node, PrepareContext, PrepareError,
    Processor, RelativeRate,
};
use tutti_midi_effects::tutti_universal_sysex::mtc::TimeCode;
use tutti_midi_effects::{MIN_STEP, MtcCounts};
use tutti_rt_metrics::SharedCounter;
use tutti_timeline::Transport;
use tutti_ump::Group;
use tutti_units::{Frame, Losses, Samples};

use crate::clock::stopped_transport;
use crate::stepped::{releases, write};
use tutti_nodes_control::SyncedTransport;

/// The Full Messages and the NAK of a block, beside its Quarter Frames.
const BESIDE: u64 = 8;

/// The messages of a final call: the rest of a Full Message and the NAK.
const FINAL: usize = 2;

/// Sends the published transport as MIDI Time Code: [`tutti_midi_effects::MtcOut`], whose
/// documentation states what each change of the transport sends.
///
/// The node has no input and one event output. It reads the transport at its output frame, so a
/// Quarter Frame comes out on the frame of its time. A node added while the transport plays sends
/// a Full Message of where it is, and Quarter Frames from the next cycle boundary.
///
/// The time code at beat 0 is `origin`, which gives the frame rate too.
///
/// A transport that follows an external source is not one to send time code from: its tempo map
/// is the song's at another speed, so its seconds are not the song's seconds. An app that follows
/// time code and has to pass it on passes on what it receives.
///
/// The output declares one event for each 64 frames of the largest block, and eight more. A
/// Quarter Frame is a quarter of a time code frame, at most 120 a second; a message past the
/// declared number is refused and counted. The node reports idle while the transport is stopped
/// and nothing is left to send.
///
/// It asks the graph for a final call: while its receivers were told that time runs, a removed
/// wire out of it gets a NAK, after the rest of a Full Message part way sent and after the
/// block's own messages, and the node goes on; its own removal gives the same at the first frame
/// of its last block.
///
/// ```
/// use tutti_nodes_midi::tutti_timeline::Transport;
/// use tutti_nodes_midi::tutti_universal_sysex::mtc::{Labels, Rate, TimeCode};
/// use tutti_nodes_midi::{MtcOut, Publisher};
/// use tutti_tempo::TempoMap;
/// use tutti_units::{Bpm, SampleRate, Samples};
///
/// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// let session = Publisher::new(Transport::new(
///     tempo,
///     Default::default(),
///     SampleRate::HZ_48000,
///     Samples::new(512),
/// ));
/// // Beat 0 is one hour.
/// let labels = Labels { hours: 1, minutes: 0, seconds: 0, frames: 0 };
/// let origin = TimeCode::new(Rate::Fps25, labels).unwrap();
/// let (_node, readings) = MtcOut::new(&session, origin);
/// assert_eq!(readings.losses.get().total(), 0);
/// ```
///
/// # The transport's rate
///
/// `prepare` refuses a transport that counts frames at another rate than the graph's
/// ([`TransportRateError`](crate::TransportRateError)), and one published later is counted in
/// [`other_rate`](MtcOutReadings::other_rate) and not followed. While it is, the node does what it
/// does at a stop, and says where the transport is anew when one at the graph's rate plays.
///
/// A transport change is exact only when it takes effect at least the graph's output latency
/// after the next block; one that takes effect sooner is heard from the node's next output frame.
#[derive(Debug)]
pub struct MtcOut {
    transport: Publisher<Transport>,
    origin: TimeCode,
    group: Group,
    readings: MtcOutReadings,
}

/// The counts of a [`MtcOut`]. Each counts from when the node was made, and a clone reads the
/// same count.
#[derive(Clone, Debug)]
pub struct MtcOutReadings {
    /// The messages the output refused (`refused`): [`MtcCounts::refused`].
    pub losses: SharedCounter<Losses>,
    /// The publications of a transport at another rate than the graph's, which the node did not
    /// follow (`refused`): [`SyncedTransport`].
    pub other_rate: SharedCounter<Losses>,
}

impl MtcOut {
    /// A node that sends the time code of what `transport` publishes, `origin` at beat 0, on the
    /// first Group, and its counts.
    #[must_use]
    pub fn new(transport: &Publisher<Transport>, origin: TimeCode) -> (Self, MtcOutReadings) {
        let readings = MtcOutReadings {
            losses: SharedCounter::new(),
            other_rate: SharedCounter::new(),
        };
        let node = Self {
            transport: transport.clone(),
            origin,
            group: Group::MIN,
            readings: readings.clone(),
        };
        (node, readings)
    }

    /// The node sending on `group` (the first without this).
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
        let events = (cx.config().max_block().get() as u64).div_ceil(MIN_STEP) + BESIDE;
        let rate = u32::try_from(events)
            .ok()
            .and_then(FixedRate::new)
            .unwrap_or(FixedRate::MAX);
        let mut ports = Declaration::new();
        let output = ports.event_output(RelativeRate::new(rate));
        ports.set_final_call(releases(FINAL));
        let processor = MtcOutProcessor {
            output,
            effect: tutti_midi_effects::MtcOut::new(self.group, self.origin),
            transport: SyncedTransport::new(&self.transport, self.readings.other_rate.clone(), cx)
                .map_err(PrepareError::failed)?,
            stopped: Box::new(stopped_transport(cx)),
            readings: self.readings.clone(),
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
    readings: MtcOutReadings,
    seen: MtcCounts,
}

impl<F: Float> Processor<F> for MtcOutProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let start = io.output_frame();
        let end = Frame::new(start.get().saturating_add(io.block_frames().get() as u64));
        let effect = &mut self.effect;
        let output = self.output;
        let stopped = &self.stopped;
        let idle = self.transport.read(|transport| {
            let mut out = io.event_output(output);
            match transport {
                Some(transport) => {
                    effect.process(transport, start..end, write(&mut out, start));
                    effect.is_idle(transport)
                }
                None => {
                    effect.halt(start, write(&mut out, start));
                    effect.is_idle(stopped)
                }
            }
        });
        let now = self.effect.counts();
        if now != self.seen {
            self.readings
                .losses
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

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        self.transport.written()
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
