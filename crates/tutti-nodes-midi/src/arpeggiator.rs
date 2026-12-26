//! [`Arpeggiator`].

use core::ops::Range;

use arc_lend::Publisher;
use tutti_buffers::Float;
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_midi_effects::{ArpSettings, Counts, Pattern, StepTiming};
use tutti_param::{Controls, Param};
use tutti_rt_metrics::SharedCounter;
use tutti_ump::{Group, Ump};
use tutti_units::{BeatDuration, Frame, Hz, Losses, Normalized};

use crate::KEY_CAPACITY;
use crate::clock::{Clock, Source, StepControl};
use crate::readings::NoteReadings;
use crate::stepped::{self, Stepped};
use tutti_nodes_control::{Published, TransportSource};

/// Plays the keys of its event input that are down, one at a time:
/// [`tutti_midi_effects::Arpeggiator`].
///
/// The ports are one event input and one event output. A node made [`free`](Self::free) steps at
/// a rate in Hz; one made [`synced`](Self::synced) steps on the grid of the published transport,
/// which it reads at its output frame: it is silent while the transport is stopped, and after a
/// seek or a loop wrap the pattern goes on from the new position. The rules of the set of keys, the
/// patterns and the notes are the effect's.
///
/// The cells are read at the start of each call. The node reports idle when no note sounds and no
/// step is to come: with no key in the set, or while its transport is stopped.
///
/// ```
/// use tutti_nodes_midi::{Arpeggiator, Pattern, StepControl};
/// use tutti_units::Hz;
///
/// let (_node, controls) = Arpeggiator::free(Hz::new(8.0), 1);
/// controls.pattern.publish(Pattern::UpDown);
/// controls.octaves.store(2);
/// assert!(matches!(controls.step, StepControl::Rate(_)));
/// ```
///
/// # The transport's rate
///
/// `prepare` refuses a transport that counts frames at another rate than the graph's
/// ([`TransportRateError`](crate::TransportRateError)), and one published later is counted in
/// [`transport_losses`](ArpeggiatorReadings::transport_losses) and not followed. While it is, a
/// synced arpeggiator does what it does at a stop: the note it sounds ends, the keys stay in the
/// set and no step is given, so no note is left sounding or put off the beat.
///
/// Each change queued on the transport
/// ([`Transport::next_change`](tutti_timeline::Transport::next_change)) is followed on its frame.
/// One published after the node rendered that frame is followed from the next one, a beat between
/// them not given, and is counted in [`transport_losses`](ArpeggiatorReadings::transport_losses) as
/// lost. So an app gives [`Machine::command`](tutti_timeline::Machine::command) the first frame no
/// node has rendered: the frames rendered, and the graph's output latency after them.
#[derive(Debug)]
pub struct Arpeggiator {
    source: Source<Hz>,
    pattern: Publisher<Pattern>,
    octaves: Param<u8>,
    gate: Param<Normalized>,
    latch: Param<bool>,
    seed: u64,
    group: Group,
    keys: usize,
    readings: ArpeggiatorReadings,
}

/// What an app reads of an [`Arpeggiator`]. A clone reads the same counts, each from when the node
/// was made.
#[derive(Clone, Debug)]
pub struct ArpeggiatorReadings {
    /// What the node refused and sent late.
    pub notes: NoteReadings,
    /// The transport changes published after the node rendered their frame (`lost`), and the
    /// publications at another rate than the graph's, which a synced node did not follow
    /// (`refused`): [`SyncedTransport`](tutti_nodes_control::SyncedTransport). A free
    /// node reads no transport.
    pub transport_losses: SharedCounter<Losses>,
}

/// The handle of an [`Arpeggiator`].
#[derive(Clone, Debug, Controls)]
pub struct ArpeggiatorControls {
    /// The rate, or the beat division.
    pub step: StepControl,
    /// The order of the notes. A publish allocates and frees: not for the audio thread.
    #[controls(skip)]
    pub pattern: Publisher<Pattern>,
    /// The octaves played: [`ArpSettings::octaves`].
    pub octaves: Param<u8>,
    /// The length of a note as a fraction of its step.
    pub gate: Param<Normalized>,
    /// Whether a chord stays once its keys are up.
    pub latch: Param<bool>,
    /// What the app reads of the node.
    #[controls(skip)]
    pub readings: ArpeggiatorReadings,
}

impl Arpeggiator {
    /// A node that steps at `rate`; `seed` fixes its [`Pattern::Random`] sequence.
    #[must_use]
    pub fn free(rate: Hz, seed: u64) -> (Self, ArpeggiatorControls) {
        let rate = Param::new(rate);
        Self::new(Source::Free(rate.clone()), StepControl::Rate(rate), seed)
    }

    /// A node that steps every `division` beats of the transport `transport` publishes.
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
        let node = Self {
            source,
            pattern: Publisher::new(settings.pattern),
            octaves: Param::new(settings.octaves),
            gate: Param::new(settings.gate),
            latch: Param::new(settings.latch),
            seed,
            group: Group::MIN,
            keys: KEY_CAPACITY,
            readings: ArpeggiatorReadings {
                notes: NoteReadings::new(),
                transport_losses: SharedCounter::new(),
            },
        };
        let controls = ArpeggiatorControls {
            step,
            pattern: node.pattern.clone(),
            octaves: node.octaves.clone(),
            gate: node.gate.clone(),
            latch: node.latch.clone(),
            readings: node.readings.clone(),
        };
        (node, controls)
    }

    /// The node playing the keys of `group` (the first without this).
    #[must_use]
    pub fn with_group(mut self, group: Group) -> Self {
        self.group = group;
        self
    }

    /// The node keeping `keys` keys that are down ([`KEY_CAPACITY`] without this).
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
        let pattern = Published::new(&self.pattern, cx);
        let mut effect = Arp {
            effect: tutti_midi_effects::Arpeggiator::new(self.group, self.keys, self.seed),
            pattern,
            octaves: self.octaves.clone(),
            gate: self.gate.clone(),
            latch: self.latch.clone(),
            settings: ArpSettings::default(),
        };
        effect.read_settings();
        Ok(stepped::prepare(
            config,
            self.keys,
            1,
            effect,
            Clock::new(&self.source, &self.readings.transport_losses, cx)
                .map_err(PrepareError::failed)?,
            self.readings.notes.clone(),
        ))
    }
}

struct Arp {
    effect: tutti_midi_effects::Arpeggiator,
    pattern: Published<Pattern>,
    octaves: Param<u8>,
    gate: Param<Normalized>,
    latch: Param<bool>,
    /// The settings last read.
    settings: ArpSettings,
}

impl Stepped for Arp {
    fn read_settings(&mut self) {
        self.settings = ArpSettings {
            pattern: self.pattern.read(|pattern| *pattern),
            octaves: self.octaves.load(),
            gate: self.gate.load(),
            latch: self.latch.load(),
        };
        self.effect.set_settings(self.settings);
    }

    fn written(&mut self) -> bool {
        self.pattern.written()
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

    fn releases(&self, emit: &mut dyn FnMut(Ump) -> bool) {
        self.effect.releases(emit);
    }

    fn max_releases(&self) -> usize {
        self.effect.max_releases()
    }

    fn counts(&self) -> Counts {
        self.effect.counts()
    }
}
