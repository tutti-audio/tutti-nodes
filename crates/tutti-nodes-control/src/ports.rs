//! The declaration of a node being prepared, and the cells its processor reads.

use core::fmt;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tutti_buffers::Float;
use tutti_graph_node::{Declaration, Io, Processor};
use tutti_param::{Param, ParamValue, Stepped};

use crate::Setting;

/// The [`Declaration`] of a node being prepared, with the cells its processor reads.
///
/// A node builds its declaration on this in place of a `Declaration` (it dereferences to one). Every
/// cell a processor reads is read through a [`Control`](crate::Control) or a [`Setting`], and both
/// are made here ([`Control::declare`](crate::Control::declare), [`setting`](Self::setting)), so the
/// set of a node's cells is complete by construction: no node lists them. [`finish`](Self::finish)
/// gives the processor a [`wakes`](Processor::wakes) that compares each of those cells with the
/// value the processor last read of it, so a write wakes a node that reported idle.
///
/// ```
/// use tutti_dsp_interpolation::Offset;
/// use tutti_nodes_control::{Control, Ports};
/// use tutti_param::Param;
/// use tutti_units::Hz;
///
/// let mut ports = Ports::new();
/// let cutoff = Control::declare(
///     &mut ports,
///     Param::new(Hz::new(1_000.0)),
///     Offset::Octaves,
///     Hz::new(20.0)..=Hz::new(20_000.0),
/// );
/// let bypass = ports.setting(Param::new(false));
/// assert_eq!(ports.audio_inputs().len(), 1);
/// # let _ = (cutoff, bypass);
/// ```
#[derive(Debug, Default)]
pub struct Ports {
    declaration: Declaration,
    cells: Vec<Arc<dyn Watched>>,
}

impl Ports {
    /// An empty declaration with no cells.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The setting that reads `cell`, a stepped value with no control input.
    pub fn setting<S: Stepped + Send + Sync + 'static>(&mut self, cell: Param<S>) -> Setting<S> {
        Setting::new(self.read(cell, |value| u64::from(value.to_step())))
    }

    /// The reading of `cell`, told apart by `bits`, added to the cells of the node.
    pub(crate) fn read<V: ParamValue + Send + Sync + 'static>(
        &mut self,
        cell: Param<V>,
        bits: fn(V) -> u64,
    ) -> Arc<Read<V>> {
        let last = AtomicU64::new(bits(cell.load()));
        let read = Arc::new(Read { cell, bits, last });
        self.cells.push(Arc::clone(&read) as Arc<dyn Watched>);
        read
    }

    /// The declaration and `processor`, boxed, which wakes when a cell of these ports holds a value
    /// other than the one the processor last read of it, or when `processor` itself says so
    /// ([`Processor::wakes`]).
    ///
    /// A processor reads the cells in the calls it applies them in. A cell it has not read since a
    /// write keeps waking it, which is what a call too short to reach a grid point needs; a
    /// processor that applies none of a cell's writes in some state (a source at amplitude 0) reads
    /// the cell there all the same, or it is never skipped again.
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

    /// The declaration and `processor`, boxed, which a write to a cell does not wake: for a node
    /// whose processor does not yet move on by the frames skipped before it reads its cells, and
    /// so takes a write on its first call after a skip.
    pub fn finish_unwoken<F: Float>(
        self,
        processor: impl Processor<F> + 'static,
    ) -> (Declaration, Box<dyn Processor<F>>) {
        (self.declaration, Box::new(processor))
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
trait Watched: fmt::Debug + Send + Sync {
    fn changed(&self) -> bool;
}

impl<V: ParamValue + Send + Sync> Watched for Read<V> {
    fn changed(&self) -> bool {
        (self.bits)(self.cell.load()) != self.last.load(Ordering::Relaxed)
    }
}

/// A processor that wakes for a write to a cell of its ports.
struct Woken<P> {
    processor: P,
    cells: Box<[Arc<dyn Watched>]>,
}

impl<F: Float, P: Processor<F>> Processor<F> for Woken<P> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        self.processor.process(io);
    }

    fn wakes(&mut self) -> bool {
        self.cells.iter().any(|cell| cell.changed()) || self.processor.wakes()
    }
}
