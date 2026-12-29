//! [`MidiFilter`].

use crate::readings::{NoteCounters, NoteLosses, NoteReadings};
use tutti_buffers::Float;
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_midi_effects::Pass;
use tutti_param::Controls;
use tutti_units::Frame;

use crate::NOTES;
use crate::notes::{self, Settings};
use tutti_graph_controls::{PublishedValueReader, Setting};

/// Keeps the messages that a [`Pass`] names and drops the rest.
///
/// Use it to split a keyboard between two instruments (two filters on one source), or to drop
/// controllers. A layer is two wires from one filter. This is [`tutti_midi_effects::MidiFilter`] as
/// a node.
///
/// A note is kept or dropped together with its per-note messages. The Note Off of a note that was
/// kept passes, whatever the pass is by then. Other rules are those of
/// [`Relay`](tutti_ump::sender::Relay).
///
/// The pass is read at the start of each call.
///
/// # Ports
///
/// One event input and one event output. The output has room for one event for each input event,
/// plus one for each note the node keeps ([`with_capacity`](Self::with_capacity)). A dropped note
/// takes one of those places until its Note Off.
///
/// # Latency, tail and idle
///
/// No latency and no tail. It rests unless a refused Note Off is still to be sent. For what happens
/// on removal see [Removing a node](crate#removing-a-node).
///
/// # Examples
///
/// The right hand of a split, from middle C (note 60) up:
///
/// ```
/// use tutti_nodes_midi::{MidiFilter, Pass};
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
/// let right = Pass { low: NoteNumber::new(60).unwrap(), ..Pass::default() };
/// let (mut node, _controls) = MidiFilter::new(right);
/// let heard = play(&mut node, &[note_on(40), note_on(64)], 1)?;
/// assert_eq!(started(&heard), [(0, 64)]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct MidiFilter {
    pass: Setting<Pass>,
    capacity: usize,
    counters: NoteCounters,
}

/// The settings and counts of a [`MidiFilter`].
#[derive(Clone, Debug, Controls)]
pub struct MidiFilterControls {
    /// What is kept of what comes from the next call on.
    ///
    /// Setting it allocates and frees, so do not do that on the audio thread.
    #[controls(skip)]
    pub pass: Setting<Pass>,
    #[controls(skip)]
    readings: NoteReadings,
}

impl MidiFilterControls {
    /// Returns what the node refused, dropped and could not match.
    ///
    /// # Examples
    ///
    /// See [`Transpose::with_capacity`](crate::Transpose::with_capacity) for an example.
    #[must_use]
    pub fn losses(&self) -> NoteLosses {
        self.readings.losses()
    }
}

impl MidiFilter {
    /// Creates a node that keeps what `pass` names, and the controls that change it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_midi::{MidiFilter, Pass};
    ///
    /// let (_node, controls) = MidiFilter::new(Pass::default());
    /// // Setting it allocates: do that off the audio thread.
    /// controls.pass.set(Pass::default());
    /// ```
    #[must_use]
    pub fn new(pass: Pass) -> (Self, MidiFilterControls) {
        let (counters, readings) = NoteReadings::new();
        let node = Self {
            pass: Setting::new(pass),
            capacity: NOTES,
            counters,
        };
        let controls = MidiFilterControls {
            pass: node.pass.clone(),
            readings,
        };
        (node, controls)
    }

    /// Returns the node keeping `capacity` notes at once, instead of [`NOTES`].
    ///
    /// A Note On past that many is refused and counted. See
    /// [`Transpose::with_capacity`](crate::Transpose::with_capacity) for an example.
    #[must_use]
    pub fn with_capacity(mut self, capacity: usize) -> Self {
        self.capacity = capacity;
        self
    }
}

impl<F: Float> Node<F> for MidiFilter {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let lent = self.pass.reader(cx);
        Ok(notes::prepare(self.capacity, lent, self.counters.clone()))
    }
}

impl Settings for PublishedValueReader<Pass> {
    type Map = Pass;

    fn read(&mut self, first: Frame, with: impl FnOnce(&Pass)) {
        PublishedValueReader::read(self, first, with);
    }

    fn written(&mut self) -> bool {
        PublishedValueReader::has_new_value(self)
    }
}
