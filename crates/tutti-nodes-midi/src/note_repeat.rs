//! [`NoteRepeat`].

use core::ops::Range;

use tutti_buffers::Float;
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_midi_effects::{Counts, RepeatSettings, StepTiming};
use tutti_nodes_control::TransportSource;
use tutti_param::{Controls, Param};
use tutti_rt_metrics::SharedCounter;
use tutti_ump::{Group, Ump};
use tutti_units::{BeatDuration, Frame, Hz, Losses, Normalized};

use crate::KEY_CAPACITY;
use crate::clock::{Clock, Source, StepControl};
use crate::readings::NoteReadings;
use crate::stepped::{self, Stepped};

/// Strikes every key of its event input that is down again at each step:
/// [`tutti_midi_effects::NoteRepeat`].
///
/// The ports, the free and synced forms, the set of keys and idle are
/// [`Arpeggiator`](crate::Arpeggiator)'s, without patterns or a latch.
///
/// ```
/// use tutti_nodes_midi::NoteRepeat;
/// use tutti_units::{Hz, Normalized};
///
/// let (_node, controls) = NoteRepeat::free(Hz::new(16.0));
/// controls.gate.store(Normalized::clamped(0.25));
/// ```
///
/// # The transport's rate
///
/// `prepare` refuses a transport that counts frames at another rate than the graph's
/// ([`TransportRateError`](crate::TransportRateError)), and one published later is counted in
/// [`transport_losses`](NoteRepeatReadings::transport_losses) and not followed. While it is, a
/// synced node does what it does at a stop: the repeat that sounds ends, the keys stay down and no
/// step is given, so no note is left sounding or put off the beat.
///
/// Each change queued on the transport
/// ([`Transport::next_change`](tutti_timeline::Transport::next_change)) is followed on its frame.
/// One published after the node rendered that frame is followed from the next one, a beat between
/// them not given, and is counted in [`transport_losses`](NoteRepeatReadings::transport_losses) as
/// lost. So an app gives [`Machine::command`](tutti_timeline::Machine::command) the first frame no
/// node has rendered: the frames rendered, and the graph's output latency after them.
#[derive(Debug)]
pub struct NoteRepeat {
    source: Source<Hz>,
    gate: Param<Normalized>,
    group: Group,
    keys: usize,
    readings: NoteRepeatReadings,
}

/// What an app reads of a [`NoteRepeat`]. A clone reads the same counts, each from when the node
/// was made.
#[derive(Clone, Debug)]
pub struct NoteRepeatReadings {
    /// What the node refused and sent late.
    pub notes: NoteReadings,
    /// The transport changes published after the node rendered their frame (`lost`), and the
    /// publications at another rate than the graph's, which a synced node did not follow
    /// (`refused`): [`SyncedTransport`](tutti_nodes_control::SyncedTransport). A free
    /// node reads no transport.
    pub transport_losses: SharedCounter<Losses>,
}

/// The handle of a [`NoteRepeat`].
#[derive(Clone, Debug, Controls)]
pub struct NoteRepeatControls {
    /// The rate, or the beat division.
    pub step: StepControl,
    /// The length of a note as a fraction of its step.
    pub gate: Param<Normalized>,
    /// What the app reads of the node.
    #[controls(skip)]
    pub readings: NoteRepeatReadings,
}

impl NoteRepeat {
    /// A node that steps at `rate`.
    #[must_use]
    pub fn free(rate: Hz) -> (Self, NoteRepeatControls) {
        let rate = Param::new(rate);
        Self::new(Source::Free(rate.clone()), StepControl::Rate(rate))
    }

    /// A node that steps every `division` beats of the transport `transport` publishes.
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
        let node = Self {
            source,
            gate: Param::new(RepeatSettings::default().gate),
            group: Group::MIN,
            keys: KEY_CAPACITY,
            readings: NoteRepeatReadings {
                notes: NoteReadings::new(),
                transport_losses: SharedCounter::new(),
            },
        };
        let controls = NoteRepeatControls {
            step,
            gate: node.gate.clone(),
            readings: node.readings.clone(),
        };
        (node, controls)
    }

    /// The node repeating the keys of `group` (the first without this).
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
        effect.read_settings();
        Ok(stepped::prepare(
            config,
            self.keys,
            self.keys.max(1),
            effect,
            Clock::new(&self.source, &self.readings.transport_losses, cx)
                .map_err(PrepareError::failed)?,
            self.readings.notes.clone(),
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
    fn read_settings(&mut self) {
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
