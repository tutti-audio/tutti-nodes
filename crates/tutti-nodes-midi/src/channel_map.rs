//! [`ChannelMap`].

use crate::readings::{NoteCounters, NoteLosses, NoteReadings};
use tutti_buffers::Float;
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_midi_effects::Routes;
use tutti_param::Controls;
use tutti_units::Frame;

use crate::NOTES;
use crate::notes::{self, Settings};
use tutti_graph_controls::{PublishedValueReader, Setting};

/// Moves messages from one Group and channel to another.
///
/// A *channel* is one of 16 parts, and a *Group* is one of 16 cables of 16 channels. Use this to
/// send a keyboard's notes to the instrument listening elsewhere. This is
/// [`tutti_midi_effects::ChannelMap`] as a node.
///
/// A note keeps the route it started with: its Note Off and its per-note messages go where its Note
/// On went. A message for a whole channel goes by the routes in force, so change a route with the
/// pedals up. A message with no channel passes unchanged. Other rules are those of
/// [`Relay`](tutti_ump::sender::Relay).
///
/// The routes are read at the start of each call.
///
/// # Ports
///
/// One event input and one event output. The output has room for one event for each input event,
/// plus one for each note the node keeps ([`with_capacity`](Self::with_capacity)).
///
/// # Latency, tail and idle
///
/// No latency and no tail. It rests unless a refused Note Off is still to be sent. For what happens
/// on removal see [Removing a node](crate#removing-a-node).
///
/// # Examples
///
/// Channel 1 goes to channel 4:
///
/// ```
/// use tutti_nodes_midi::{ChannelMap, Routes};
/// use tutti_ump::{Address, Group};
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
/// let channel = |number| Address { group: Group::MIN, channel: MidiChannel::new(number).unwrap() };
/// let (mut node, _controls) = ChannelMap::new(Routes::identity().with(channel(0), channel(3)));
/// let heard = play(&mut node, &[note_on(60)], 1)?;
/// assert_eq!(heard[0].1.words()[0] >> 16 & 0xF, 3); // the channel of the packet
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct ChannelMap {
    routes: Setting<Routes>,
    capacity: usize,
    counters: NoteCounters,
}

/// The settings and counts of a [`ChannelMap`].
#[derive(Clone, Debug, Controls)]
pub struct ChannelMapControls {
    /// The routes for what comes from the next call on.
    ///
    /// Setting it allocates and frees, so do not do that on the audio thread.
    #[controls(skip)]
    pub routes: Setting<Routes>,
    #[controls(skip)]
    readings: NoteReadings,
}

impl ChannelMapControls {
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

impl ChannelMap {
    /// Creates a node that routes by `routes`, and the controls that change them.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_midi::{ChannelMap, Routes};
    ///
    /// let (_node, controls) = ChannelMap::new(Routes::identity());
    /// // Setting it allocates: do that off the audio thread.
    /// controls.routes.set(Routes::identity());
    /// ```
    #[must_use]
    pub fn new(routes: Routes) -> (Self, ChannelMapControls) {
        let (counters, readings) = NoteReadings::new();
        let node = Self {
            routes: Setting::new(routes),
            capacity: NOTES,
            counters,
        };
        let controls = ChannelMapControls {
            routes: node.routes.clone(),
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

impl<F: Float> Node<F> for ChannelMap {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let lent = self.routes.reader(cx);
        Ok(notes::prepare(self.capacity, lent, self.counters.clone()))
    }
}

impl Settings for PublishedValueReader<Routes> {
    type Map = Routes;

    fn read(&mut self, first: Frame, with: impl FnOnce(&Routes)) {
        PublishedValueReader::read(self, first, with);
    }

    fn written(&mut self) -> bool {
        PublishedValueReader::has_new_value(self)
    }
}
