//! [`ChannelMap`].

use arc_lend::Publisher;
use tutti_buffers::Float;
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_midi_effects::Routes;
use tutti_param::Controls;

use crate::NOTES;
use crate::notes::{self, Settings};
use crate::readings::NoteReadings;
use tutti_nodes_control::Published;

/// Moves the channel voice messages of its event input from one Group and channel to another:
/// [`tutti_midi_effects::ChannelMap`].
///
/// The ports are one event input and one event output. A note keeps the route it started with: its
/// Note Off and its per-note messages go where its Note On went. A channel-wide message goes by
/// the routes in force, so change a route with the pedals up. A message with no channel passes
/// unchanged. The rest of the rules are [`NoteLedger`](tutti_midi_effects::NoteLedger)'s.
///
/// The routes are read at the start of each call. The output declares one event for each event of
/// the input and one for each note the node keeps ([`with_capacity`](Self::with_capacity)). A
/// removed wire out of the node, and the node's removal, give a Note Off for each note sounding,
/// and then lift the pedals it passed on and left down
/// ([`NoteLedger::releases`](tutti_midi_effects::NoteLedger::releases)). A bypass the graph does
/// not tell a node of: what sounds past a bypassed node is ended by an All Notes Off sent through
/// it beforehand.
///
/// The node reports idle unless a Note Off the output refused is still to be sent.
///
/// ```
/// use tutti_nodes_midi::{ChannelMap, Routes};
///
/// let (_node, controls) = ChannelMap::new(Routes::identity());
/// // Publishing allocates: call it off the audio thread.
/// controls.routes.publish(Routes::identity());
/// ```
#[derive(Debug)]
pub struct ChannelMap {
    routes: Publisher<Routes>,
    capacity: usize,
    readings: NoteReadings,
}

/// The handle of a [`ChannelMap`].
#[derive(Clone, Debug, Controls)]
pub struct ChannelMapControls {
    /// The routes of what comes from the next call on. A publish allocates and frees: not for the
    /// audio thread.
    #[controls(skip)]
    pub routes: Publisher<Routes>,
    /// What the node refused, dropped and could not match.
    #[controls(skip)]
    pub readings: NoteReadings,
}

impl ChannelMap {
    /// A node that routes by `routes`, and the handle that changes them.
    #[must_use]
    pub fn new(routes: Routes) -> (Self, ChannelMapControls) {
        let node = Self {
            routes: Publisher::new(routes),
            capacity: NOTES,
            readings: NoteReadings::new(),
        };
        let controls = ChannelMapControls {
            routes: node.routes.clone(),
            readings: node.readings.clone(),
        };
        (node, controls)
    }

    /// The node keeping `capacity` notes at once ([`NOTES`] without this). A Note On past them is
    /// refused and counted.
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
        let lent = Published::new(&self.routes, cx);
        Ok(notes::prepare(self.capacity, lent, self.readings.clone()))
    }
}

impl Settings for Published<Routes> {
    type Map = Routes;

    fn read(&mut self, with: impl FnOnce(&Routes)) {
        Published::read(self, with);
    }

    fn written(&mut self) -> bool {
        Published::written(self)
    }
}
