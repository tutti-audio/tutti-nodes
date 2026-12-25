//! [`MidiDelay`].

use arc_lend::Publisher;
use tutti_buffers::Float;
use tutti_graph_node::{
    Declaration, EventInput, EventOutput, EventWriter, FixedRate, Io, Node, PrepareContext,
    PrepareError, Processor, RelativeRate,
};
use tutti_midi_effects::{Counts, DelaySettings, MAX_REPEATS};
use tutti_param::Param;
use tutti_rt_metrics::SharedCounter;
use tutti_timeline::Transport;
use tutti_units::{BeatDuration, Frame, Losses, Normalized, Samples, Seconds};

use crate::NOTES;
use crate::clock::{Clock, IntervalControl, Source};
use crate::events::each_event;
use crate::notes::MOST_NOTES;
use crate::readings::NoteReadings;
use crate::stepped::{releases, write};

/// The events of echoes to come a [`MidiDelay`] keeps unless it is made with another capacity.
pub const ECHO_EVENTS: usize = 512;

/// Sends its event input on, and each note again at an interval, weaker each time:
/// [`tutti_midi_effects::MidiDelay`].
///
/// The ports are one event input and one event output. A node made [`free`](Self::free) spaces
/// the echoes by a time; one made [`synced`](Self::synced) by beats of the published transport's
/// tempo, which it reads at its output frame. A synced echo waits for its beats to pass, so a
/// change of tempo moves it and a seek or a loop wrap does not, and a stop of that transport ends
/// the echoes. A musical delay is not latency: the node declares none.
///
/// The cells are read at the start of each call. The node reports idle when no echo is to come or
/// sounding.
///
/// ```
/// use tutti_nodes_midi::MidiDelay;
/// use tutti_units::Seconds;
///
/// let (_node, controls) = MidiDelay::free(Seconds::new(0.25));
/// controls.repeats.store(4);
/// ```
///
/// # The transport's rate
///
/// `prepare` refuses a transport that counts frames at another rate than the graph's
/// ([`TransportRateError`](crate::TransportRateError)), and one published later is counted in
/// [`other_rate`](MidiDelayControls::other_rate) and not followed. While it is, a synced delay does what it does at a
/// stop: it drops the echoes to come and ends those that sound, so none is left sounding or put off the beat.
///
/// A transport change is exact only when it takes effect at least the graph's output latency after the next block; one
/// that takes effect sooner is heard from the node's next output frame, and a beat before that frame (the downbeat of a
/// Play included) is not given.
#[derive(Debug)]
pub struct MidiDelay {
    source: Source<Seconds>,
    repeats: Param<u8>,
    decay: Param<Normalized>,
    capacity: usize,
    readings: NoteReadings,
    other_rate: SharedCounter<Losses>,
}

/// The handle of a [`MidiDelay`].
#[derive(Clone, Debug)]
pub struct MidiDelayControls {
    /// The time or the beats between echoes.
    pub interval: IntervalControl,
    /// The echoes of each note, at most [`MAX_REPEATS`].
    pub repeats: Param<u8>,
    /// The factor from one velocity to the next.
    pub decay: Param<Normalized>,
    /// What the node refused (an echo past its capacity is a refused note) and sent late.
    pub readings: NoteReadings,
    /// The publications of a transport at another rate than the graph's, which a synced node did
    /// not follow (`refused`): [`SyncedTransport`](tutti_nodes_control::SyncedTransport). A free
    /// node reads no transport.
    pub other_rate: SharedCounter<Losses>,
}

impl MidiDelay {
    /// A node that spaces echoes by `interval`.
    #[must_use]
    pub fn free(interval: Seconds) -> (Self, MidiDelayControls) {
        let interval = Param::new(interval);
        Self::new(
            Source::Free(interval.clone()),
            IntervalControl::Time(interval),
        )
    }

    /// A node that spaces echoes by `division` beats of the transport `transport` publishes.
    #[must_use]
    pub fn synced(
        transport: &Publisher<Transport>,
        division: BeatDuration,
    ) -> (Self, MidiDelayControls) {
        let division = Param::new(division);
        Self::new(
            Source::Synced(transport.clone(), division.clone()),
            IntervalControl::Division(division),
        )
    }

    fn new(source: Source<Seconds>, interval: IntervalControl) -> (Self, MidiDelayControls) {
        let settings = DelaySettings::default();
        let node = Self {
            source,
            repeats: Param::new(settings.repeats),
            decay: Param::new(settings.decay),
            capacity: ECHO_EVENTS,
            readings: NoteReadings::new(),
            other_rate: SharedCounter::new(),
        };
        let controls = MidiDelayControls {
            interval,
            repeats: node.repeats.clone(),
            decay: node.decay.clone(),
            readings: node.readings.clone(),
            other_rate: node.other_rate.clone(),
        };
        (node, controls)
    }

    /// The node keeping `events` events of echoes to come, two for each echo ([`ECHO_EVENTS`]
    /// without this).
    #[must_use]
    pub fn with_capacity(mut self, events: usize) -> Self {
        self.capacity = events;
        self
    }
}

impl<F: Float> Node<F> for MidiDelay {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let capacity = self.capacity.min(MOST_NOTES);
        // What a window can hold beside the echoes of its own input: the queue, the sounding
        // echoes one All Notes Off ends, and the Note Offs passing through that were refused.
        let kept = u32::try_from((2 * capacity + NOTES).min(MOST_NOTES))
            .ok()
            .and_then(FixedRate::new)
            .unwrap_or(FixedRate::MAX);
        let mut ports = Declaration::new();
        let input = ports.event_input();
        let factor = 1 + u32::from(MAX_REPEATS);
        let output = ports.event_output(RelativeRate::new(kept).with_term(input, factor));
        let effect = tutti_midi_effects::MidiDelay::new(NOTES, capacity);
        ports.set_final_call(releases(effect.max_releases()));
        let processor = Delay {
            input,
            output,
            effect,
            clock: Clock::new(&self.source, &self.other_rate, cx).map_err(PrepareError::failed)?,
            repeats: self.repeats.clone(),
            decay: self.decay.clone(),
            settings: DelaySettings::default(),
            readings: self.readings.clone(),
            seen: Counts::default(),
        };
        Ok((ports, Box::new(processor)))
    }
}

struct Delay {
    input: EventInput,
    output: EventOutput,
    effect: tutti_midi_effects::MidiDelay,
    clock: Clock<Seconds>,
    repeats: Param<u8>,
    decay: Param<Normalized>,
    /// The settings last read.
    settings: DelaySettings,
    readings: NoteReadings,
    seen: Counts,
}

impl<F: Float> Processor<F> for Delay {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let Self {
            input,
            output,
            effect,
            clock,
            ..
        } = self;
        let start = io.output_frame();
        let end = Frame::new(start.get().saturating_add(io.block_frames().get() as u64));
        self.settings = DelaySettings {
            repeats: self.repeats.load(),
            decay: self.decay.load(),
        };
        effect.set_settings(self.settings);
        clock.delay(|timing| {
            let mut out = io.event_output(*output);
            effect.begin(start..end, timing, write(&mut out, start));
            each_event(io, *input, *output, |offset, packet, out| {
                let at = Frame::new(start.get().saturating_add(offset.get() as u64));
                effect.advance(at, timing, write(out, start));
                effect.receive(at, packet, timing, write(out, start));
            });
            let mut out = io.event_output(*output);
            effect.advance(end, timing, write(&mut out, start));
        });
        self.readings.add(self.effect.counts(), &mut self.seen);
        if self.effect.is_idle() {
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
        let settings = DelaySettings {
            repeats: self.repeats.load(),
            decay: self.decay.load(),
        };
        settings != self.settings || self.clock.written()
    }
}
