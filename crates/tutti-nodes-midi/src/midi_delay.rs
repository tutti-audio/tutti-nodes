//! [`MidiDelay`].

use crate::readings::{NoteCounters, NoteReadings};
use tutti_buffers::Float;
use tutti_graph_node::{
    Declaration, EventInput, EventOutput, EventWriter, FixedRate, Io, Node, PrepareContext,
    PrepareError, Processor, RelativeRate,
};
use tutti_midi_effects::{Counts, DelaySettings, MAX_REPEATS};
use tutti_nodes_control::TransportSource;
use tutti_param::{Controls, Param};
use tutti_rt_metrics::{SharedCounter, SharedCounterWriter, shared_counter};
use tutti_units::{BeatDuration, Frame, Losses, Normalized, Samples, Seconds};

use crate::NOTES;
use crate::clock::{Clock, IntervalControl, Source, delay_spans};
use crate::events::each_event;
use crate::notes::MOST_NOTES;
use crate::stepped::{releases, write};

/// The events of echoes still to come that a [`MidiDelay`] keeps, unless made with another number.
pub const ECHO_EVENTS: usize = 512;

/// An echo for notes: each note is played again after a time, weaker each time.
///
/// The input goes on as it is. This is [`tutti_midi_effects::MidiDelay`] as a node. A node made
/// [`free`](Self::free) spaces the echoes by a time; one made [`synced`](Self::synced) by beats of
/// a transport's tempo.
///
/// A synced echo waits for its beats to pass, so a change of tempo moves it and a jump in the song
/// does not. A stop of the transport ends the echoes. While the transport is at another rate than
/// the graph (see [Following a transport](crate#following-a-transport)), the delay does the same.
/// The delay is music, not processing latency, so the node reports none.
///
/// The settings are read at the start of each call.
///
/// # Ports
///
/// One event input and one event output.
///
/// # Latency, tail and idle
///
/// No latency. It rests when no echo is to come or sounding.
///
/// # Examples
///
/// A note and two echoes, 10 ms (480 frames at 48 kHz) apart:
///
/// ```
/// use tutti_nodes_midi::MidiDelay;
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
/// let (mut node, controls) = MidiDelay::free(Seconds::new(0.01));
/// controls.repeats.store(2);
/// let heard = play(&mut node, &[note_on(60)], 3)?;
/// assert_eq!(started(&heard), [(0, 60), (480, 60), (960, 60)]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct MidiDelay {
    source: Source<Seconds>,
    repeats: Param<u8>,
    decay: Param<Normalized>,
    capacity: usize,
    counters: NoteCounters,
    transport_losses: SharedCounterWriter<Losses>,
}

/// The counts of a [`MidiDelay`]. A clone reads the same counts.
#[derive(Clone, Debug)]
pub struct MidiDelayReadings {
    /// What the node refused and sent late. An echo past its capacity counts as a refused note.
    pub notes: NoteReadings,
    /// Transport changes the node did not follow.
    ///
    /// As for [`ArpeggiatorReadings`](crate::ArpeggiatorReadings::transport_losses).
    pub transport_losses: SharedCounter<Losses>,
}

/// The settings and counts of a [`MidiDelay`].
#[derive(Clone, Debug, Controls)]
pub struct MidiDelayControls {
    /// The time or the beats between echoes.
    pub interval: IntervalControl,
    /// The echoes of each note, at most [`MAX_REPEATS`].
    pub repeats: Param<u8>,
    /// How much weaker each echo is: its velocity times this.
    pub decay: Param<Normalized>,
    /// The counts of the node.
    #[controls(skip)]
    pub readings: MidiDelayReadings,
}

impl MidiDelay {
    /// Creates a node whose echoes are `interval` apart.
    ///
    /// See [`MidiDelay`] for an example.
    #[must_use]
    pub fn free(interval: Seconds) -> (Self, MidiDelayControls) {
        let interval = Param::new(interval);
        Self::new(
            Source::Free(interval.clone()),
            IntervalControl::Time(interval),
        )
    }

    /// Creates a node whose echoes are `division` beats apart, by the transport that `transport`
    /// publishes.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_midi::{IntervalControl, MidiDelay};
    /// use tutti_units::{BeatDuration, Frame, Samples};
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
    /// let (_node, controls) = MidiDelay::synced(&session, BeatDuration::new(0.5));
    /// assert!(matches!(controls.interval, IntervalControl::Division(_)));
    /// ```
    #[must_use]
    pub fn synced(
        transport: impl Into<TransportSource>,
        division: BeatDuration,
    ) -> (Self, MidiDelayControls) {
        let division = Param::new(division);
        Self::new(
            Source::Synced(transport.into(), division.clone()),
            IntervalControl::Division(division),
        )
    }

    fn new(source: Source<Seconds>, interval: IntervalControl) -> (Self, MidiDelayControls) {
        let settings = DelaySettings::default();
        let (counters, notes) = NoteReadings::new();
        let (transport_losses, transport_count) = shared_counter();
        let readings = MidiDelayReadings {
            notes,
            transport_losses: transport_count,
        };
        let node = Self {
            source,
            repeats: Param::new(settings.repeats),
            decay: Param::new(settings.decay),
            capacity: ECHO_EVENTS,
            counters,
            transport_losses,
        };
        let controls = MidiDelayControls {
            interval,
            repeats: node.repeats.clone(),
            decay: node.decay.clone(),
            readings,
        };
        (node, controls)
    }

    /// Returns the node keeping `events` events of echoes to come, instead of [`ECHO_EVENTS`].
    ///
    /// Each echo takes two: its Note On and its Note Off.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_midi::MidiDelay;
    /// use tutti_units::Seconds;
    ///
    /// let (node, _controls) = MidiDelay::free(Seconds::new(0.25));
    /// let node = node.with_capacity(64);
    /// ```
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
            clock: Clock::new(&self.source, &self.transport_losses, cx)
                .map_err(PrepareError::failed)?,
            repeats: self.repeats.clone(),
            decay: self.decay.clone(),
            settings: DelaySettings::default(),
            readings: self.counters.clone(),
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
    readings: NoteCounters,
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
        let block = start..start + io.block_frames();
        self.settings = DelaySettings {
            repeats: self.repeats.load(),
            decay: self.decay.load(),
        };
        effect.set_settings(self.settings);
        clock.delay(block.clone(), |timing| {
            // As a node that plays in steps does.
            let mut spans = delay_spans(timing, block.clone()).peekable();
            let mut now = timing;
            let mut to_frame = |effect: &mut tutti_midi_effects::MidiDelay,
                                at: Frame,
                                out: &mut EventWriter<'_>| {
                while let Some((span, timing)) = spans.next_if(|(span, _)| span.start <= at) {
                    if span.start > start {
                        effect.advance(span.start, now, write(out, start));
                    }
                    now = timing;
                    effect.begin(span, now, write(out, start));
                }
                effect.advance(at, now, write(out, start));
                now
            };
            to_frame(effect, start, &mut io.event_output(*output));
            each_event(io, *input, *output, |offset, packet, out| {
                let at = start + offset;
                let timing = to_frame(effect, at, out);
                effect.receive(at, packet, timing, write(out, start));
            });
            to_frame(effect, block.end, &mut io.event_output(*output));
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

    fn wakes(&mut self, first: Frame, frames: Samples) -> bool {
        let settings = DelaySettings {
            repeats: self.repeats.load(),
            decay: self.decay.load(),
        };
        settings != self.settings || self.clock.wakes(first, frames)
    }
}
