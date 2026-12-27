//! The declaration of a node being prepared, and the knobs its processor reads.

use core::fmt;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tutti_buffers::Float;
use tutti_graph_node::{Declaration, EventOutput, EventWriter, Io, Processor};
use tutti_param::{Param, ParamValue, Stepped};
use tutti_rt_seqlock::Generation;
use tutti_units::{Frame, Samples};

use crate::Choice;

/// A node's declaration that also remembers its knobs, so that changing one wakes the node.
///
/// Build a node's ports on this in place of a `Declaration`, which it dereferences to. Make each
/// knob with [`Control::declare`](crate::Control::declare) or [`choice`](Self::choice), then end
/// `prepare` with [`finish`](Self::finish).
///
/// # Examples
///
/// ```
/// use tutti_dsp_interpolation::Offset;
/// use tutti_nodes_control::{Control, Ports};
/// use tutti_param::Param;
/// use tutti_units::Hz;
///
/// let mut ports = Ports::new();
/// let range = Hz::new(20.0)..=Hz::new(20_000.0);
/// let cutoff = Control::declare(&mut ports, Param::new(Hz::new(1_000.0)), Offset::Octaves, range);
/// let bypass = ports.choice(Param::new(false));
///
/// // The control has an input. The switch has none.
/// assert_eq!(ports.audio_inputs().len(), 1);
/// # let _ = (cutoff, bypass);
/// ```
#[derive(Debug, Default)]
pub struct Ports {
    declaration: Declaration,
    cells: Vec<Arc<dyn LastRead>>,
}

impl Ports {
    /// Creates an empty declaration with no knobs.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns a [`Choice`] that reads the knob `cell`, a switch or a choice.
    ///
    /// It adds no port.
    ///
    /// See [`Choice`] for an example.
    pub fn choice<S: Stepped + Send + Sync + 'static>(&mut self, cell: Param<S>) -> Choice<S> {
        Choice::new(self.read(cell, |value| u64::from(value.to_step())))
    }

    /// The reading of `cell`, told apart by `bits`, added to the cells of the node.
    pub(crate) fn read<V: ParamValue + Send + Sync + 'static>(
        &mut self,
        cell: Param<V>,
        bits: fn(V) -> u64,
    ) -> Arc<Read<V>> {
        let last = AtomicU64::new(bits(cell.load()));
        let read = Arc::new(Read { cell, bits, last });
        self.cells.push(Arc::clone(&read) as Arc<dyn LastRead>);
        read
    }

    /// Returns the declaration and the boxed `processor`, ready to return from `prepare`.
    ///
    /// The processor is woken from idle when a knob made on these ports differs from the value last
    /// read of it, or when its own [`Processor::wakes`] says so.
    ///
    /// A knob that was written and not read since keeps waking the node. So a processor reads each
    /// knob in the calls where it uses it, and also while a new value would change nothing, or it
    /// never sleeps.
    ///
    /// See the [crate page](crate#examples) for an example.
    pub fn finish<F: Float>(
        self,
        processor: impl Processor<F> + 'static,
    ) -> (Declaration, Box<dyn Processor<F>>) {
        let woken = Woken {
            processor,
            cells: self.cells.into_boxed_slice(),
        };
        (self.declaration, Box::new(woken))
    }
}

impl Deref for Ports {
    type Target = Declaration;

    fn deref(&self) -> &Declaration {
        &self.declaration
    }
}

impl DerefMut for Ports {
    fn deref_mut(&mut self) -> &mut Declaration {
        &mut self.declaration
    }
}

/// A cell and the bits of the value last read of it.
pub(crate) struct Read<V: ParamValue> {
    cell: Param<V>,
    bits: fn(V) -> u64,
    last: AtomicU64,
}

impl<V: ParamValue> Read<V> {
    /// The cell's value, recorded as read.
    pub(crate) fn load(&self) -> V {
        let value = self.cell.load();
        // Written and compared by the processor's own thread; the cell orders what the app wrote.
        self.last.store((self.bits)(value), Ordering::Relaxed);
        value
    }
}

impl<V: ParamValue> fmt::Debug for Read<V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Read")
            .field("bits", &(self.bits)(self.cell.load()))
            .finish_non_exhaustive()
    }
}

/// A cell whose value may differ from the one last read.
trait LastRead: fmt::Debug + Send + Sync {
    fn has_changed(&self) -> bool;
}

impl<V: ParamValue + Send + Sync> LastRead for Read<V> {
    fn has_changed(&self) -> bool {
        (self.bits)(self.cell.load()) != self.last.load(Ordering::Relaxed)
    }
}

/// A processor that wakes for a write to a cell of its ports.
struct Woken<P> {
    processor: P,
    cells: Box<[Arc<dyn LastRead>]>,
}

impl<F: Float, P: Processor<F>> Processor<F> for Woken<P> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        self.processor.process(io);
    }

    fn end(&mut self, io: &mut Io<'_, '_, F>) {
        self.processor.end(io);
    }

    fn release(&mut self, port: EventOutput, events: &mut EventWriter<'_>) {
        self.processor.release(port, events);
    }

    fn adopted(&mut self, generation: Generation) {
        self.processor.adopted(generation);
    }

    fn wakes(&mut self, output_frame: Frame, block_frames: Samples) -> bool {
        self.cells.iter().any(|cell| cell.has_changed())
            || self.processor.wakes(output_frame, block_frames)
    }
}
