//! [`ClockOut`].

use arc_lend::Publisher;
use tutti_buffers::Float;
use tutti_graph_node::{
    Declaration, EventOutput, EventWriter, FixedRate, Io, Node, PrepareContext, PrepareError,
    Processor, RelativeRate,
};
use tutti_midi_effects::{ClockCounts, MIN_STEP};
use tutti_rt_metrics::SharedCounter;
use tutti_timeline::Transport;
use tutti_ump::Group;
use tutti_units::{Frame, Losses, Samples};

use crate::clock::stopped_transport;
use crate::stepped::{releases, write};
use tutti_nodes_control::SyncedTransport;

/// The messages of a jump and of a start, beside the Clocks of a block.
const BESIDE: u64 = 8;

/// Sends the published transport as MIDI Beat Clock, Start, Stop, Continue and Song Position
/// Pointer: [`tutti_midi_effects::ClockOut`], whose documentation states what each change of the
/// transport sends.
///
/// The node has no input and one event output. It reads the transport at its output frame, so a
/// Clock comes out on the frame of its place in the song. A node added while the transport plays
/// points the receivers at where it is and continues. A graph latency that grows moves its output
/// frame on past frames it does not write: where a Clock's line is among them, the receivers are
/// pointed at the song again on the next quarter note.
///
/// The output declares one event for each 64 frames of the largest block, and eight more. A
/// quarter note is 24 Clocks, so that is room for tempos to 1 875 BPM at 48 kHz; a message past it
/// is refused and counted. The node reports idle while the transport is stopped.
///
/// It asks the graph for a final call: while its receivers are told to play, a removed wire out of
/// it gets a Stop, after the block's own messages, and the node goes on; its own removal gives a
/// Stop at the first frame of its last block.
///
/// ```
/// use tutti_nodes_midi::tutti_timeline::Transport;
/// use tutti_nodes_midi::{ClockOut, Publisher};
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
/// let (_node, readings) = ClockOut::new(&session);
/// assert_eq!(readings.unplaced.get().total(), 0);
/// ```
///
/// # The transport's rate
///
/// `prepare` refuses a transport that counts frames at another rate than the graph's
/// ([`TransportRateError`](crate::TransportRateError)), and one published later is counted in
/// [`transport_losses`](ClockOutReadings::transport_losses) and not followed. While it is, the node does what it does at a stop: it
/// sends Stop, so no receiver runs on a wrong clock, and tells them the position and to go on when a transport at the
/// graph's rate plays.
///
/// Each change queued on the transport ([`Transport::next_change`]) is followed on its frame. One published after the
/// node rendered that frame is followed from the next one, a beat between them not given, and is counted in
/// [`transport_losses`](ClockOutReadings::transport_losses) as lost. So an app gives [`Machine::command`](tutti_timeline::Machine::command) the
/// first frame no node has rendered: the frames rendered, and the graph's output latency after them.
#[derive(Debug)]
pub struct ClockOut {
    transport: Publisher<Transport>,
    group: Group,
    readings: ClockOutReadings,
}

/// The counts of a [`ClockOut`]. Each counts from when the node was made, and a clone reads the
/// same count.
#[derive(Clone, Debug)]
pub struct ClockOutReadings {
    /// The messages the output refused (`refused`): [`ClockCounts::refused`].
    pub losses: SharedCounter<Losses>,
    /// The starts of playback no Song Position Pointer reaches (`lost`): [`ClockCounts::unplaced`].
    pub unplaced: SharedCounter<Losses>,
    /// The transport changes published after the node rendered their frame (`lost`), and the
    /// publications at another rate than the graph's, which the node did not follow
    /// (`refused`): [`SyncedTransport`].
    pub transport_losses: SharedCounter<Losses>,
}

impl ClockOut {
    /// A node that sends what `transport` publishes, on the first Group, and its counts.
    #[must_use]
    pub fn new(transport: &Publisher<Transport>) -> (Self, ClockOutReadings) {
        let readings = ClockOutReadings {
            losses: SharedCounter::new(),
            unplaced: SharedCounter::new(),
            transport_losses: SharedCounter::new(),
        };
        let node = Self {
            transport: transport.clone(),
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

impl<F: Float> Node<F> for ClockOut {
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
        // One Stop, over a removed wire and at the end.
        ports.set_final_call(releases(1));
        let processor = ClockOutProcessor {
            output,
            effect: tutti_midi_effects::ClockOut::new(self.group),
            transport: SyncedTransport::new(
                &self.transport,
                self.readings.transport_losses.clone(),
                cx,
            )
            .map_err(PrepareError::failed)?,
            stopped: Box::new(stopped_transport(cx)),
            readings: self.readings.clone(),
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
    readings: ClockOutReadings,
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
            self.readings
                .losses
                .add(Losses::refused(now.refused - self.seen.refused));
            self.readings
                .unplaced
                .add(Losses::lost(now.unplaced - self.seen.unplaced));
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
