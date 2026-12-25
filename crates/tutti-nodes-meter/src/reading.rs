//! The reading a meter publishes: a quantity and the output frame it covers, copied whole by a
//! reader, and the cells that carry it.

use bytemuck::{Pod, Zeroable};
use core::marker::PhantomData;
use std::sync::Arc;
use tutti_graph_node::PrepareError;
use tutti_rt_request_flags::{AtomicRequestFlags, RequestFlag};
use tutti_rt_seqlock::{Attempt, SeqLockReader, SeqLockWriter};
use tutti_rt_slot::{Returned, SlotReceiver, SlotSender, slot};
use tutti_units::{Bipolar, Db, Frame};

/// A quantity a [`Reading`] holds, stored as the `f64` its [`tutti_units::Quantity::get`] gives.
pub trait ReadingValue: tutti_units::Quantity + 'static {
    /// The quantity stored as `value`, or `None` for a value the quantity refuses.
    #[must_use]
    fn from_f64(value: f64) -> Option<Self>;
}

impl ReadingValue for Db {
    fn from_f64(value: f64) -> Option<Self> {
        Some(Self::new(value))
    }
}

impl ReadingValue for Bipolar {
    fn from_f64(value: f64) -> Option<Self> {
        Self::new(value)
    }
}

/// A quantity and the output frame it covers, exactly as the node measured them.
///
/// [`frame`](Self::frame) is the output frame the reading is current at: the measurement covers
/// every frame before it. It is the graph's output frame of the block's end, so an app compares
/// it with the frame the session is playing and delays what it shows by the difference. A
/// [`Readout`] never gives a quantity with another reading's frame.
///
/// ```
/// use tutti_nodes_meter::Reading;
/// use tutti_units::{Db, Frame};
///
/// let reading = Reading::new(Frame::new(48_000), Some(Db::new(-3.014)));
/// assert_eq!(reading.frame(), Frame::new(48_000));
/// assert_eq!(reading.value(), Some(Db::new(-3.014)));
/// assert_eq!(Reading::<Db>::none().value(), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading<Q> {
    frame: Frame,
    value: Option<Q>,
}

impl<Q: ReadingValue> Reading<Q> {
    /// The reading of `value` at `frame`; `None` is a reading of nothing yet, as a loudness
    /// before its window has filled.
    #[must_use]
    pub const fn new(frame: Frame, value: Option<Q>) -> Self {
        Self { frame, value }
    }

    /// Nothing measured, at frame 0: what a [`Readout`] gives until the node writes it.
    #[must_use]
    pub const fn none() -> Self {
        Self::new(Frame::ZERO, None)
    }

    /// The output frame the reading is current at.
    #[must_use]
    pub const fn frame(self) -> Frame {
        self.frame
    }

    /// The quantity, or `None` before anything was measured.
    #[must_use]
    pub const fn value(self) -> Option<Q> {
        self.value
    }
}

/// [`Reading::none`].
impl<Q: ReadingValue> Default for Reading<Q> {
    fn default() -> Self {
        Self::none()
    }
}

/// The bytes a reading is copied as: the frame, the value and whether there is one.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct Raw {
    frame: u64,
    value: f64,
    /// Nonzero when `value` is a measurement.
    present: u64,
}

/// Where a reading is written: the one writer of a [`Readout`]'s cell, on the audio thread.
#[derive(Debug)]
pub(crate) struct Writer<Q> {
    cell: SeqLockWriter<Raw>,
    quantity: PhantomData<fn(Q)>,
}

impl<Q: ReadingValue> Writer<Q> {
    /// Replaces the reading. Does not allocate, free, lock or wait.
    pub(crate) fn set(&mut self, reading: Reading<Q>) {
        self.cell.write(Raw {
            frame: reading.frame.get(),
            value: reading.value.map_or(0.0, tutti_units::Quantity::get),
            present: u64::from(reading.value.is_some()),
        });
    }
}

/// The reading of a meter, read from any thread. Clones read the same cell.
///
/// A read gives the last reading the node wrote, whole: its quantity and its frame are from one
/// write, and both are the exact values the node measured. Before the first write it is
/// [`Reading::none`].
#[derive(Debug)]
pub struct Readout<Q> {
    cell: SeqLockReader<Raw>,
    quantity: PhantomData<fn() -> Q>,
}

impl<Q> Clone for Readout<Q> {
    fn clone(&self) -> Self {
        Self {
            cell: self.cell.clone(),
            quantity: PhantomData,
        }
    }
}

impl<Q: ReadingValue> Readout<Q> {
    /// The last reading the node wrote.
    ///
    /// Wait-free for the node. A read that overlaps a write is discarded and made again, so it
    /// ends once the write, a few stores, has.
    #[must_use]
    pub fn get(&self) -> Reading<Q> {
        loop {
            match self.cell.read_once() {
                Attempt::Unwritten => return Reading::none(),
                Attempt::Stable(_, raw) => {
                    let value = (raw.present != 0).then(|| Q::from_f64(raw.value)).flatten();
                    return Reading::new(Frame::new(raw.frame), value);
                }
                Attempt::Torn => std::thread::yield_now(),
            }
        }
    }
}

/// A writer and the reader of its cell. Allocates; call it on the control side.
pub(crate) fn cell<Q: ReadingValue>() -> (Writer<Q>, Readout<Q>) {
    let cell = SeqLockWriter::new();
    let readout = Readout {
        cell: cell.reader(),
        quantity: PhantomData,
    };
    (
        Writer {
            cell,
            quantity: PhantomData,
        },
        readout,
    )
}

/// The writers of a node, which the node keeps while no processor has them and takes back when
/// the processor drops, so a node prepared again writes the same cells.
pub(crate) struct Parked<W: Send> {
    /// The writers, while no processor has them.
    at_rest: Option<W>,
    /// The sender of the slot the current processor receives from.
    lent: Option<SlotSender<W>>,
}

impl<W: Send> Parked<W> {
    pub(crate) fn new(writers: W) -> Self {
        Self {
            at_rest: Some(writers),
            lent: None,
        }
    }

    /// The receiver the processor of this prepare reads the writers from. They return to the node
    /// when the processor drops, on the control side.
    ///
    /// # Errors
    ///
    /// [`PrepareError`] while the processor of an earlier prepare is alive.
    pub(crate) fn lend(&mut self) -> Result<SlotReceiver<W>, PrepareError> {
        if self.at_rest.is_none() {
            self.at_rest = self
                .lent
                .as_mut()
                .and_then(SlotSender::take_back)
                .map(Returned::into_inner);
        }
        let writers = self.at_rest.take().ok_or_else(|| {
            PrepareError::failed(
                "a meter has one processor at a time, and one still writes its readings",
            )
        })?;
        let (mut sender, receiver) = slot();
        if let Err(writers) = sender.send(writers) {
            self.at_rest = Some(writers);
            return Err(PrepareError::failed(
                "the meter could not hand its writers on",
            ));
        }
        self.lent = Some(sender);
        Ok(receiver)
    }
}

impl<W: Send> core::fmt::Debug for Parked<W> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Parked")
            .field("at_rest", &self.at_rest.is_some())
            .finish_non_exhaustive()
    }
}

/// The two ends of the cells of a row of readings, in one order.
pub(crate) struct Cells<Q: ReadingValue> {
    /// What the processor writes.
    pub(crate) writers: Box<[Writer<Q>]>,
    /// What the app reads.
    pub(crate) readouts: Box<[Readout<Q>]>,
}

/// One cell for each of `count` readings. Allocates; call it on the control side.
pub(crate) fn cells<Q: ReadingValue>(count: usize) -> Cells<Q> {
    let (writers, readouts): (Vec<_>, Vec<_>) = (0..count).map(|_| cell()).unzip();
    Cells {
        writers: writers.into(),
        readouts: readouts.into(),
    }
}

/// The request flag a [`Reset`] raises.
const CLEAR: RequestFlag = RequestFlag::new(0).unwrap();

/// The request an app raises to start a meter's measurement again: a true peak's hold, a
/// loudness's integrated reading and loudness range. Clones share the request; the node takes it
/// at its next block.
///
/// ```
/// use tutti_nodes_meter::Reset;
///
/// let reset = Reset::new();
/// reset.request();
/// ```
#[derive(Clone, Debug, Default)]
pub struct Reset(Arc<AtomicRequestFlags>);

impl Reset {
    /// A request that nothing has raised. Allocates; call it on the control side.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks the node to start again. Wait-free, from any thread.
    pub fn request(&self) {
        self.0.raise(CLEAR);
    }

    /// Whether a request was raised since the last call, and clears it. The audio thread calls
    /// it once per block.
    pub(crate) fn take(&self) -> bool {
        self.0.take().contains(CLEAR)
    }
}

#[cfg(test)]
mod tests;
