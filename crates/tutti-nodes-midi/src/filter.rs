//! [`MidiFilter`].

use arc_lend::Publisher;
use tutti_buffers::Float;
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_midi_effects::Pass;
use tutti_param::Controls;

use crate::NOTES;
use crate::notes::{self, Settings};
use crate::readings::NoteReadings;
use tutti_nodes_control::Published;

/// Keeps what a [`Pass`] names of its event input and drops the rest:
/// [`tutti_midi_effects::MidiFilter`].
///
/// The ports are one event input and one event output. A keyboard split is two filters on one
/// source, and a layer two wires from it. A note is kept or dropped with its per-note messages, and
/// the Note Off of a note that was kept passes, whatever the pass is by then. The rest of the rules
/// are [`NoteLedger`](tutti_midi_effects::NoteLedger)'s.
///
/// The pass is read at the start of each call. The output declares one event for each event of the
/// input and one for each note the node keeps ([`with_capacity`](Self::with_capacity)); a note
/// that is dropped takes a place among them until its Note Off. A removed wire
/// out of the node, and the node's removal, give a Note Off for each note sounding, and then lift the pedals it
/// passed on and left down ([`NoteLedger::releases`](tutti_midi_effects::NoteLedger::releases)). A bypass the
/// graph does not tell a node of: what sounds past a bypassed node is ended by an All Notes Off
/// sent through it beforehand.
///
/// The node reports idle unless a Note Off the output refused is still to be sent.
///
/// ```
/// use tutti_nodes_midi::{MidiFilter, Pass};
/// use tutti_ump::midi1::channel_voice::NoteNumber;
///
/// // The keys from C4 up: the right hand of a split.
/// let right = Pass { low: NoteNumber::new(60).unwrap(), ..Pass::default() };
/// let (_node, controls) = MidiFilter::new(right);
/// controls.pass.publish(Pass::default());
/// ```
#[derive(Debug)]
pub struct MidiFilter {
    pass: Publisher<Pass>,
    capacity: usize,
    readings: NoteReadings,
}

/// The handle of a [`MidiFilter`].
#[derive(Clone, Debug, Controls)]
pub struct MidiFilterControls {
    /// What is kept of what comes from the next call on. A publish allocates and frees: not for
    /// the audio thread.
    #[controls(skip)]
    pub pass: Publisher<Pass>,
    /// What the node refused, dropped and could not match.
    #[controls(skip)]
    pub readings: NoteReadings,
}

impl MidiFilter {
    /// A node that keeps what `pass` names, and the handle that changes it.
    #[must_use]
    pub fn new(pass: Pass) -> (Self, MidiFilterControls) {
        let node = Self {
            pass: Publisher::new(pass),
            capacity: NOTES,
            readings: NoteReadings::new(),
        };
        let controls = MidiFilterControls {
            pass: node.pass.clone(),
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

impl<F: Float> Node<F> for MidiFilter {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let lent = Published::new(&self.pass, cx);
        Ok(notes::prepare(self.capacity, lent, self.readings.clone()))
    }
}

impl Settings for Published<Pass> {
    type Map = Pass;

    fn read(&mut self, with: impl FnOnce(&Pass)) {
        Published::read(self, with);
    }

    fn written(&mut self) -> bool {
        Published::written(self)
    }
}
