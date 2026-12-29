//! [`NoteRepeat`].

use crate::readings::{NoteCounters, NoteReadings};
use core::ops::Range;

use tutti_buffers::Float;
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_graph_transport::TransportSource;
use tutti_midi_effects::{Counts, RepeatSettings, StepTiming};
use tutti_param::{Controls, Param};
use tutti_rt_metrics::{SharedCounter, SharedCounterWriter, shared_counter};
use tutti_ump::{Group, Ump};
use tutti_units::{BeatDuration, Frame, Hz, Losses, Normalized, Samples};

use crate::KEY_CAPACITY;
use crate::clock::{Clock, Source, StepControl};
use crate::stepped::{self, Stepped};

/// Strikes every key that is down again and again, as a drum machine's note repeat does.
///
/// This is [`tutti_midi_effects::NoteRepeat`] as a node. Ports, the free and synced forms, the set
/// of keys and idle are as for [`Arpeggiator`](crate::Arpeggiator), without patterns or a latch.
///
/// The settings are read at the start of each call. While a synced node's transport is at another
/// rate than the graph (see [Following a transport](crate#following-a-transport)), the repeat ends,
/// the keys stay down and no step is given.
///
/// # Examples
///
/// One key, 8 strikes a second, one every 6000 frames at 48 kHz:
///
/// ```
/// use tutti_nodes_midi::NoteRepeat;
/// use tutti_units::Hz;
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
/// let (mut node, _controls) = NoteRepeat::free(Hz::new(8.0));
/// let heard = play(&mut node, &[note_on(36)], 24)?;
/// let strikes = started(&heard);
/// assert_eq!(strikes.len(), 3);
/// assert_eq!(strikes[2].0 - strikes[1].0, 6000);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct NoteRepeat {
    source: Source<Hz>,
    gate: Param<Normalized>,
    group: Group,
    keys: usize,
    counters: NoteCounters,
    transport_losses: SharedCounterWriter<Losses>,
}

/// The counts of a [`NoteRepeat`]. A clone reads the same counts.
#[derive(Clone, Debug)]
pub struct NoteRepeatReadings {
    /// What the node refused and sent late.
    pub notes: NoteReadings,
    /// Transport changes the node did not follow.
    ///
    /// As for [`ArpeggiatorReadings`](crate::ArpeggiatorReadings::transport_losses).
    pub transport_losses: SharedCounter<Losses>,
}

/// The settings and counts of a [`NoteRepeat`].
#[derive(Clone, Debug, Controls)]
pub struct NoteRepeatControls {
    /// How fast it strikes: a rate, or a length in beats.
    pub step: StepControl,
    /// How long each note is, as a fraction of its step.
    pub gate: Param<Normalized>,
    /// The counts of the node.
    #[controls(skip)]
    pub readings: NoteRepeatReadings,
}

impl NoteRepeat {
    /// Creates a node that strikes at `rate` times a second.
    ///
    /// See [`NoteRepeat`] for an example.
    #[must_use]
    pub fn free(rate: Hz) -> (Self, NoteRepeatControls) {
        let rate = Param::new(rate);
        Self::new(Source::Free(rate.clone()), StepControl::Rate(rate))
    }

    /// Creates a node that strikes every `division` beats of the transport that `transport`
    /// publishes.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_midi::{NoteRepeat, StepControl};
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
    /// let (_node, controls) = NoteRepeat::synced(&session, BeatDuration::new(0.25));
    /// assert!(matches!(controls.step, StepControl::Division(_)));
    /// ```
    #[must_use]
    pub fn synced(
        transport: impl Into<TransportSource>,
        division: BeatDuration,
    ) -> (Self, NoteRepeatControls) {
        let division = Param::new(division);
        Self::new(
            Source::Synced(transport.into(), division.clone()),
            StepControl::Division(division),
        )
    }

    fn new(source: Source<Hz>, step: StepControl) -> (Self, NoteRepeatControls) {
        let (counters, notes) = NoteReadings::new();
        let (transport_losses, transport_count) = shared_counter();
        let readings = NoteRepeatReadings {
            notes,
            transport_losses: transport_count,
        };
        let node = Self {
            source,
            gate: Param::new(RepeatSettings::default().gate),
            group: Group::MIN,
            keys: KEY_CAPACITY,
            counters,
            transport_losses,
        };
        let controls = NoteRepeatControls {
            step,
            gate: node.gate.clone(),
            readings,
        };
        (node, controls)
    }

    /// Returns the node repeating the keys of `group`, instead of the first Group.
    ///
    /// See [`Arpeggiator::with_group`](crate::Arpeggiator::with_group) for an example.
    #[must_use]
    pub fn with_group(mut self, group: Group) -> Self {
        self.group = group;
        self
    }

    /// Returns the node keeping `keys` keys that are down, instead of [`KEY_CAPACITY`].
    ///
    /// See [`Arpeggiator::with_capacity`](crate::Arpeggiator::with_capacity) for an example.
    #[must_use]
    pub fn with_capacity(mut self, keys: usize) -> Self {
        self.keys = keys;
        self
    }
}

impl<F: Float> Node<F> for NoteRepeat {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let config = cx.config();
        let mut effect = Repeat {
            effect: tutti_midi_effects::NoteRepeat::new(self.group, self.keys),
            gate: self.gate.clone(),
            settings: RepeatSettings::default(),
        };
        effect.read_settings(Frame::ZERO);
        Ok(stepped::prepare(
            config,
            effect,
            Clock::new(&self.source, &self.transport_losses, cx).map_err(PrepareError::failed)?,
            self.counters.clone(),
        ))
    }
}

struct Repeat {
    effect: tutti_midi_effects::NoteRepeat,
    gate: Param<Normalized>,
    /// The settings last read.
    settings: RepeatSettings,
}

impl Stepped for Repeat {
    fn read_settings(&mut self, _: Frame) {
        self.settings = RepeatSettings {
            gate: self.gate.load(),
        };
        self.effect.set_settings(self.settings);
    }

    fn written(&mut self) -> bool {
        self.gate.load() != self.settings.gate
    }

    fn begin(
        &mut self,
        span: Range<Frame>,
        timing: StepTiming<'_>,
        emit: &mut dyn FnMut(Frame, Ump) -> bool,
    ) {
        self.effect.begin(span, timing, emit);
    }

    fn advance(
        &mut self,
        to: Frame,
        timing: StepTiming<'_>,
        emit: &mut dyn FnMut(Frame, Ump) -> bool,
    ) {
        self.effect.advance(to, timing, emit);
    }

    fn receive(&mut self, at: Frame, packet: Ump, emit: &mut dyn FnMut(Frame, Ump) -> bool) {
        self.effect.receive(at, packet, emit);
    }

    fn is_idle(&self, timing: StepTiming<'_>) -> bool {
        self.effect.is_idle(timing)
    }

    fn for_each_release(&self, emit: &mut dyn FnMut(Ump) -> bool) {
        self.effect.for_each_release(emit);
    }

    fn max_output(&self, frames: Samples) -> usize {
        self.effect.max_output(frames)
    }

    fn max_releases(&self) -> usize {
        self.effect.max_releases()
    }

    fn counts(&self) -> Counts {
        self.effect.counts()
    }
}
