//! [`Transpose`].

use tutti_buffers::Float;
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_midi_effects::Transposition;
use tutti_param::{Controls, Param};
use tutti_units::Semitones;

use crate::NOTES;
use crate::notes::{self, Settings};
use crate::readings::NoteReadings;

/// Moves every note of its event input by a number of semitones:
/// [`tutti_midi_effects::Transpose`].
///
/// The ports are one event input and one event output. A note keeps the shift it started with: its
/// Note Off and its per-note messages go to the note its Note On went to, whatever the cell holds
/// by then. A note that leaves 0 to 127 is dropped with its per-note messages, and counted. The
/// rest of the rules are [`NoteLedger`](tutti_midi_effects::NoteLedger)'s.
///
/// The cell is read at the start of each call. It is rounded to the nearest semitone, and a shift
/// past -128 or 127 semitones reads as that end.
///
/// The output declares one event for each event of the input and one for each note the node keeps
/// ([`with_capacity`](Self::with_capacity)). A removed wire
/// out of the node, and the node's removal, give a Note Off for each note sounding, and then lift the pedals it
/// passed on and left down ([`NoteLedger::releases`](tutti_midi_effects::NoteLedger::releases)). A bypass the
/// graph does not tell a node of: what sounds past a bypassed node is ended by an All Notes Off
/// sent through it beforehand.
///
/// The node reports idle unless a Note Off the output refused is still to be sent.
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_midi::Transpose;
/// use tutti_units::Semitones;
///
/// let (mut node, controls) = Transpose::new(Semitones::new(12.0));
/// controls.semitones.store(Semitones::new(-12.0));
/// let (declaration, _processor) = prepare_alone::<f32>(&mut node, &RenderConfig::default())?;
/// assert_eq!(declaration.event_outputs().len(), 1);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Transpose {
    semitones: Param<Semitones>,
    capacity: usize,
    readings: NoteReadings,
}

/// The handle of a [`Transpose`].
#[derive(Clone, Debug, Controls)]
pub struct TransposeControls {
    /// The shift of the notes that start from the next call on.
    pub semitones: Param<Semitones>,
    /// What the node refused, dropped and could not match.
    #[controls(skip)]
    pub readings: NoteReadings,
}

impl Transpose {
    /// A node that moves notes by `semitones`, and the handle that changes it.
    #[must_use]
    pub fn new(semitones: Semitones) -> (Self, TransposeControls) {
        let node = Self {
            semitones: Param::new(semitones),
            capacity: NOTES,
            readings: NoteReadings::new(),
        };
        let controls = TransposeControls {
            semitones: node.semitones.clone(),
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

impl<F: Float> Node<F> for Transpose {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let shift = Shift {
            last: self.semitones.load().get(),
            cell: self.semitones.clone(),
        };
        Ok(notes::prepare(self.capacity, shift, self.readings.clone()))
    }
}

struct Shift {
    cell: Param<Semitones>,
    /// The value last read of the cell.
    last: f64,
}

impl Settings for Shift {
    type Map = Transposition;

    fn read(&mut self, with: impl FnOnce(&Transposition)) {
        self.last = self.cell.load().get();
        // The cast saturates, and takes a NaN to 0.
        with(&Transposition(self.last.round() as i8));
    }

    fn written(&mut self) -> bool {
        self.cell.load().get().to_bits() != self.last.to_bits()
    }
}
