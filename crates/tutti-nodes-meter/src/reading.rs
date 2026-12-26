//! The reading a meter gives: a value and the frame it was measured up to, and how it leaves the
//! audio thread.

use bytemuck::{Pod, Zeroable};
use core::marker::PhantomData;
use std::sync::Arc;
use tutti_graph_node::PrepareError;
use tutti_rt_request_flags::{AtomicRequestFlags, RequestFlag};
use tutti_rt_seqlock::{Attempt, SeqLockReader, SeqLockWriter};
use tutti_rt_slot::{Returned, SlotReceiver, SlotSender, slot};
use tutti_units::{Bipolar, Db, Frame};

/// A unit a [`Reading`] can hold: [`Db`] or [`Bipolar`].
pub trait ReadingValue: tutti_units::Quantity + 'static {
    /// Returns `value` in this unit, or `None` if the unit does not allow it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_meter::ReadingValue;
    /// use tutti_units::Bipolar;
    ///
    /// assert!(Bipolar::from_f64(-1.0).is_some());
    /// // A correlation or a balance stays within -1 to 1.
    /// assert!(Bipolar::from_f64(1.5).is_none());
    /// ```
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

/// One measurement: a value, and the frame it was measured up to.
///
/// The [`frame`](Self::frame) counts the samples the graph has played: the measurement covers the
/// signal before it. To show a meter in step with the sound, wait until the sound card has played
/// that frame. The value and the frame of a reading always belong together.
///
/// # Examples
///
/// ```
/// use tutti_nodes_meter::Reading;
/// use tutti_units::{Db, Frame};
///
/// // One second in at 48 kHz, a level of -3 dB.
/// let reading = Reading::new(Frame::new(48_000), Some(Db::new(-3.0)));
/// assert_eq!(reading.frame(), Frame::new(48_000));
/// assert_eq!(reading.value(), Some(Db::new(-3.0)));
///
/// // Before anything is measured there is no value.
/// assert_eq!(Reading::<Db>::none().value(), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading<Q> {
    frame: Frame,
    value: Option<Q>,
}

impl<Q: ReadingValue> Reading<Q> {
    /// Creates a reading of `value` measured up to `frame`.
    ///
    /// A meter makes these for you. A `value` of `None` means nothing is measured yet. See
    /// [`Reading`] for an example.
    #[must_use]
    pub const fn new(frame: Frame, value: Option<Q>) -> Self {
        Self { frame, value }
    }

    /// Returns the reading a meter has before it runs: no value, at frame 0.
    #[must_use]
    pub const fn none() -> Self {
        Self::new(Frame::ZERO, None)
    }

    /// Returns the frame the value was measured up to.
    #[must_use]
    pub const fn frame(self) -> Frame {
        self.frame
    }

    /// Returns the value, or `None` if nothing has been measured yet.
    #[must_use]
    pub const fn value(self) -> Option<Q> {
        self.value
    }
}

/// Returns [`Reading::none`].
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

/// One value of a meter, which you read from any thread.
///
/// It gives the latest [`Reading`] the meter wrote. Clones read the same value. Before the meter
/// first runs it gives [`Reading::none`].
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
    /// Returns the latest reading.
    ///
    /// It never makes the audio thread wait. A call that meets a write in progress tries again,
    /// which takes as long as that write, a few instructions.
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

/// Asks a meter to start its measurement again.
///
/// A [`TruePeakMeter`](crate::TruePeakMeter) forgets its peak, and a
/// [`LoudnessMeter`](crate::LoudnessMeter) forgets the programme so far. The meter acts on the
/// request at its next block. Clones send the same request.
///
/// # Examples
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_meter::TruePeakMeter;
///
/// let (_node, controls) = TruePeakMeter::<f32>::new(ChannelMap::MONO);
/// // From any thread, at any time.
/// controls.reset.request();
/// ```
#[derive(Clone, Debug, Default)]
pub struct Reset(Arc<AtomicRequestFlags>);

impl Reset {
    /// Creates a request that no meter listens to yet.
    ///
    /// The `reset` field of a meter's controls is the one you want.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks for a fresh start.
    ///
    /// It never waits, and can be called from any thread. See [`Reset`] for an example.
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
