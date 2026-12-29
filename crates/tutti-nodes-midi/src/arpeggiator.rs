//! [`Arpeggiator`].

use crate::readings::{NoteCounters, NoteReadings};
use core::ops::Range;

use tutti_buffers::Float;
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_midi_effects::{ArpSettings, Counts, Pattern, StepTiming};
use tutti_param::{Controls, Param};
use tutti_rt_metrics::{SharedCounter, SharedCounterWriter, shared_counter};
use tutti_ump::{Group, Ump};
use tutti_units::{BeatDuration, Frame, Hz, Losses, Normalized, Samples};

use crate::KEY_CAPACITY;
use crate::clock::{Clock, Source, StepControl};
use crate::stepped::{self, Stepped};
use tutti_graph_controls::{PublishedValueReader, Setting};
use tutti_graph_transport::TransportSource;

/// Plays the keys that are down one after another: hold a chord and hear it broken up.
///
/// This is [`tutti_midi_effects::Arpeggiator`] as a node. Make it [`free`](Self::free) to step at a
/// rate of your choosing, or [`synced`](Self::synced) to step on the beats of a transport. The
/// patterns, the set of keys and the notes follow the effect's rules.
///
/// A synced node is silent while the transport is stopped, and after a jump the pattern goes on
/// from the new position. See [Following a transport](crate#following-a-transport): while the
/// transport is at another rate than the graph, the note ends, the keys stay and no step is given.
///
/// The settings are read at the start of each call.
///
/// # Ports
///
/// One event input and one event output.
///
/// # Latency, tail and idle
///
/// No latency. It rests when no note sounds and none is to come: with no key down, or while its
/// transport is stopped.
///
/// # Examples
///
/// Two keys down, at 8 steps a second, or one every 6000 frames at 48 kHz:
///
/// ```
/// use tutti_nodes_midi::Arpeggiator;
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
/// let (mut node, _controls) = Arpeggiator::free(Hz::new(8.0), 1);
/// let heard = play(&mut node, &[note_on(60), note_on(64)], 24)?;
/// let keys: Vec<u8> = started(&heard).iter().map(|&(_, key)| key).collect();
/// assert_eq!(keys, [60, 64, 60]); // up, and around again
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Arpeggiator {
    source: Source<Hz>,
    pattern: Setting<Pattern>,
    octaves: Param<u8>,
    gate: Param<Normalized>,
    latch: Param<bool>,
    seed: u64,
    group: Group,
    keys: usize,
    counters: NoteCounters,
    transport_losses: SharedCounterWriter<Losses>,
}

/// The counts of an [`Arpeggiator`]. A clone reads the same counts.
#[derive(Clone, Debug)]
pub struct ArpeggiatorReadings {
    /// What the node refused and sent late.
    pub notes: NoteReadings,
    /// Transport changes the node did not follow.
    ///
    /// Changes published after their frame was rendered count as lost, and transports at another
    /// rate than the graph's as refused. A free node reads no transport.
    pub transport_losses: SharedCounter<Losses>,
}

/// The settings and counts of an [`Arpeggiator`].
#[derive(Clone, Debug, Controls)]
pub struct ArpeggiatorControls {
    /// How fast it steps: a rate, or a length in beats.
    pub step: StepControl,
    /// The order of the notes.
    ///
    /// Setting it allocates and frees, so do not do that on the audio thread.
    #[controls(skip)]
    pub pattern: Setting<Pattern>,
    /// How many octaves it plays: [`ArpSettings::octaves`].
    pub octaves: Param<u8>,
    /// How long each note is, as a fraction of its step.
    pub gate: Param<Normalized>,
    /// Whether a chord keeps playing after its keys come up.
    pub latch: Param<bool>,
    /// The counts of the node.
    #[controls(skip)]
    pub readings: ArpeggiatorReadings,
}

impl Arpeggiator {
    /// Creates a node that steps at `rate` times a second.
    ///
    /// `seed` fixes the sequence of [`Pattern::Random`].
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_midi::{Arpeggiator, Pattern, StepControl};
    /// use tutti_units::Hz;
    ///
    /// let (_node, controls) = Arpeggiator::free(Hz::new(8.0), 1);
    /// controls.pattern.set(Pattern::UpDown);
    /// controls.octaves.store(2);
    /// assert!(matches!(controls.step, StepControl::Rate(_)));
    /// ```
    #[must_use]
    pub fn free(rate: Hz, seed: u64) -> (Self, ArpeggiatorControls) {
        let rate = Param::new(rate);
        Self::new(Source::Free(rate.clone()), StepControl::Rate(rate), seed)
    }

    /// Creates a node that steps every `division` beats of the transport that `transport`
    /// publishes.
    ///
    /// `seed` fixes the sequence of [`Pattern::Random`].
    ///
    /// # Examples
    ///
    /// A step every sixteenth note, a quarter of a beat:
    ///
    /// ```
    /// use tutti_nodes_midi::{Arpeggiator, StepControl};
    /// use tutti_units::{BeatDuration, Samples, Frame};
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
    /// let (_node, controls) = Arpeggiator::synced(&session, BeatDuration::new(0.25), 1);
    /// assert!(matches!(controls.step, StepControl::Division(_)));
    /// ```
    #[must_use]
    pub fn synced(
        transport: impl Into<TransportSource>,
        division: BeatDuration,
        seed: u64,
    ) -> (Self, ArpeggiatorControls) {
        let division = Param::new(division);
        Self::new(
            Source::Synced(transport.into(), division.clone()),
            StepControl::Division(division),
            seed,
        )
    }

    fn new(source: Source<Hz>, step: StepControl, seed: u64) -> (Self, ArpeggiatorControls) {
        let settings = ArpSettings::default();
        let (counters, notes) = NoteReadings::new();
        let (transport_losses, transport_count) = shared_counter();
        let readings = ArpeggiatorReadings {
            notes,
            transport_losses: transport_count,
        };
        let node = Self {
            source,
            pattern: Setting::new(settings.pattern),
            octaves: Param::new(settings.octaves),
            gate: Param::new(settings.gate),
            latch: Param::new(settings.latch),
            seed,
            group: Group::MIN,
            keys: KEY_CAPACITY,
            counters,
            transport_losses,
        };
        let controls = ArpeggiatorControls {
            step,
            pattern: node.pattern.clone(),
            octaves: node.octaves.clone(),
            gate: node.gate.clone(),
            latch: node.latch.clone(),
            readings,
        };
        (node, controls)
    }

    /// Returns the node playing the keys of `group`, instead of the first Group.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_midi::Arpeggiator;
    /// use tutti_ump::Group;
    /// use tutti_units::Hz;
    ///
    /// let (node, _controls) = Arpeggiator::free(Hz::new(8.0), 1);
    /// let node = node.with_group(Group::new(1).unwrap());
    /// ```
    #[must_use]
    pub fn with_group(mut self, group: Group) -> Self {
        self.group = group;
        self
    }

    /// Returns the node keeping `keys` keys that are down, instead of [`KEY_CAPACITY`].
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_midi::Arpeggiator;
    /// use tutti_units::Hz;
    ///
    /// let (node, _controls) = Arpeggiator::free(Hz::new(8.0), 1);
    /// let node = node.with_capacity(8);
    /// ```
    #[must_use]
    pub fn with_capacity(mut self, keys: usize) -> Self {
        self.keys = keys;
        self
    }
}

impl<F: Float> Node<F> for Arpeggiator {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let config = cx.config();
        let pattern = self.pattern.reader(cx);
        let effect = Arp {
            effect: tutti_midi_effects::Arpeggiator::new(self.group, self.keys, self.seed),
            pattern,
            octaves: self.octaves.clone(),
            gate: self.gate.clone(),
            latch: self.latch.clone(),
            settings: ArpSettings::default(),
        };
        Ok(stepped::prepare(
            config,
            effect,
            Clock::new(&self.source, &self.transport_losses, cx).map_err(PrepareError::failed)?,
            self.counters.clone(),
        ))
    }
}

struct Arp {
    effect: tutti_midi_effects::Arpeggiator,
    pattern: PublishedValueReader<Pattern>,
    octaves: Param<u8>,
    gate: Param<Normalized>,
    latch: Param<bool>,
    /// The settings last read.
    settings: ArpSettings,
}

impl Stepped for Arp {
    fn read_settings(&mut self, first: Frame) {
        self.settings = ArpSettings {
            pattern: self.pattern.read(first, |pattern| *pattern),
            octaves: self.octaves.load(),
            gate: self.gate.load(),
            latch: self.latch.load(),
        };
        self.effect.set_settings(self.settings);
    }

    fn written(&mut self) -> bool {
        self.pattern.has_new_value()
            || self.octaves.load() != self.settings.octaves
            || self.gate.load() != self.settings.gate
            || self.latch.load() != self.settings.latch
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
