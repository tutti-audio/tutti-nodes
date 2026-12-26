//! The queue between a producer and an audio inlet, and the writer the producer holds.

use crate::position::{PositionWriter, positions};
use crate::{InletPositions, PushError, WidthMismatch};
use rtrb::{Consumer, Producer, RingBuffer};
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex, PoisonError};
use tutti_buffers::{ChannelCount, ChannelMap, Float, Interleaved, Planes, PlanesMut};
use tutti_rt_metrics::Counter;
use tutti_units::{Losses, SampleRate, SampleSpan, Samples};

/// The producer's end of an audio inlet's queue.
///
/// It writes whole frames (a *frame* is one sample of each channel), and it never waits. It can
/// move to another thread, and one thread writes at a time.
///
/// See [`PushError`] and the [crate page](crate#examples) for examples.
#[derive(Debug)]
pub struct InletWriter<F: Float> {
    producer: Producer<F>,
    map: ChannelMap,
    rate: SampleRate,
    capacity: Samples,
    losses: Counter<Losses>,
    positions: InletPositions,
    /// The frames the pushes so far wrote.
    accepted: u64,
}

impl<F: Float> InletWriter<F> {
    /// Returns the channels a frame must have.
    #[must_use]
    pub const fn map(&self) -> ChannelMap {
        self.map
    }

    /// Returns the sample rate the producer writes at, which is the graph's.
    #[must_use]
    pub const fn sample_rate(&self) -> SampleRate {
        self.rate
    }

    /// Returns the number of frames the queue holds when full.
    #[must_use]
    pub const fn capacity(&self) -> Samples {
        self.capacity
    }

    /// `Err` when a view of `view` channels is not as wide as the inlet's map.
    fn check_width<T>(&self, view: ChannelCount) -> Result<(), PushError<T>> {
        let inlet = self.map.channels();
        if view == inlet {
            Ok(())
        } else {
            Err(PushError::Width(WidthMismatch { inlet, view }))
        }
    }

    /// Returns the number of frames there is room for now.
    #[must_use]
    pub fn remaining_capacity(&self) -> Samples {
        Samples::new(self.producer.slots() / self.map.channels().count().max(1))
    }

    /// Returns how many frames the node played as silence because the queue had run out.
    ///
    /// The count is in the `lost` field, only grows, and is not reset by reading it.
    #[must_use]
    pub fn losses(&self) -> Losses {
        self.losses.get()
    }

    /// Returns the number of frames written so far.
    ///
    /// This is also the number the next frame written gets, counting from 0, which
    /// [`InletPosition::input`](crate::InletPosition::input) refers to.
    #[must_use]
    pub const fn accepted(&self) -> u64 {
        self.accepted
    }

    /// Returns a reader of which written frame was played at which output frame.
    ///
    /// See [`InletPositions`] for an example.
    #[must_use]
    pub fn positions(&self) -> InletPositions {
        self.positions.clone()
    }

    /// Writes `frames` to the queue, all of them or none.
    ///
    /// The samples are *interleaved*: left, right, left, right.
    ///
    /// # Errors
    ///
    /// Returns [`PushError::Full`] with `frames` if there is not room for all of them,
    /// [`PushError::Disconnected`] with `frames` if the node has been dropped, and
    /// [`PushError::Width`] if `frames` has another number of channels than [`map`](Self::map).
    /// Nothing is written then, and nothing counts as lost.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::{ChannelMap, Interleaved};
    /// use tutti_nodes_inlet::Inlet;
    /// use tutti_units::{SampleRate, Samples};
    ///
    /// let (_node, mut writer) =
    ///     Inlet::<f32>::new(ChannelMap::STEREO, Samples::new(1024), SampleRate::HZ_48000);
    /// // Two stereo frames.
    /// let frames = Interleaved::new(&[0.1, -0.1, 0.2, -0.2], ChannelMap::STEREO.channels()).unwrap();
    /// writer.push(frames)?;
    /// assert_eq!(writer.accepted(), 2);
    /// assert_eq!(writer.remaining_capacity(), Samples::new(1022));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn push<'a>(
        &mut self,
        frames: Interleaved<'a, F>,
    ) -> Result<(), PushError<Interleaved<'a, F>>> {
        self.check_width(frames.channels())?;
        if self.producer.is_abandoned() {
            return Err(PushError::Disconnected(frames));
        }
        let samples = frames.samples();
        let Ok(mut chunk) = self.producer.write_chunk(samples.len()) else {
            return Err(PushError::Full(frames));
        };
        let (head, tail) = chunk.as_mut_slices();
        let (first, rest) = samples.split_at(head.len());
        head.copy_from_slice(first);
        tail.copy_from_slice(rest);
        chunk.commit_all();
        self.accepted += (samples.len() / self.map.channels().count().max(1)) as u64;
        Ok(())
    }

    /// Writes `frames`, stored one channel after another (*planar*), to the queue.
    ///
    /// It is otherwise [`push`](Self::push).
    ///
    /// # Errors
    ///
    /// As [`push`](Self::push).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::{ChannelMap, Planes};
    /// use tutti_nodes_inlet::Inlet;
    /// use tutti_units::{SampleRate, Samples};
    ///
    /// let (_node, mut writer) =
    ///     Inlet::<f32>::new(ChannelMap::MONO, Samples::new(1024), SampleRate::HZ_48000);
    /// writer.push_planes(Planes::mono(&[0.1, 0.2]))?;
    /// assert_eq!(writer.accepted(), 2);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn push_planes<'a>(
        &mut self,
        frames: Planes<'a, F>,
    ) -> Result<(), PushError<Planes<'a, F>>> {
        self.check_width(frames.channels())?;
        if self.producer.is_abandoned() {
            return Err(PushError::Disconnected(frames));
        }
        let width = self.map.channels().count();
        let count = frames.frames().get();
        let Ok(mut chunk) = self.producer.write_chunk(count * width) else {
            return Err(PushError::Full(frames));
        };
        let (head, tail) = chunk.as_mut_slices();
        let mut slots = head.iter_mut().chain(tail.iter_mut());
        for frame in 0..count {
            for channel in 0..width {
                if let Some(slot) = slots.next() {
                    *slot = frames.plane(channel)[frame];
                }
            }
        }
        chunk.commit_all();
        self.accepted += count as u64;
        Ok(())
    }
}

/// The node's end of an audio inlet's ring, and what goes on with it from one processor to the
/// next.
pub(crate) struct RingEnd<F> {
    pub(crate) consumer: Consumer<F>,
    /// The accepted frames read out of the ring, played or dropped: the number of the frame at its
    /// front, from 0.
    pub(crate) taken: u64,
    pub(crate) position: PositionWriter,
}

impl<F: Float> RingEnd<F> {
    /// Says that the frames after those taken so far are not played without a gap.
    pub(crate) fn end_position(&mut self) {
        self.position.end_at(SampleSpan::clamped(self.taken as f64));
    }
}

impl<F> core::fmt::Debug for RingEnd<F> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RingEnd")
            .field("taken", &self.taken)
            .finish_non_exhaustive()
    }
}

/// A ring of `capacity` frames of `map`, the producer's end wrapped as an [`InletWriter`] and the
/// node's end.
pub(crate) fn ring<F: Float>(
    map: ChannelMap,
    capacity: Samples,
    rate: SampleRate,
    losses: Counter<Losses>,
) -> (InletWriter<F>, RingEnd<F>) {
    let (producer, consumer) =
        RingBuffer::new(capacity.get().saturating_mul(map.channels().count()));
    let (position, reader) = positions();
    let writer = InletWriter {
        producer,
        map,
        rate,
        capacity,
        losses,
        positions: reader,
        accepted: 0,
    };
    let end = RingEnd {
        consumer,
        taken: 0,
        position,
    };
    (writer, end)
}

/// Moves `frames` frames from the front of `consumer` to the planes of `out` from frame `start`.
/// The ring holds whole frames, and the caller has checked that it holds `frames` of them.
pub(crate) fn pop_into<F: Float>(
    consumer: &mut Consumer<F>,
    out: &mut PlanesMut<'_, F>,
    start: usize,
    frames: usize,
) {
    let width = out.channels().count();
    let Ok(chunk) = consumer.read_chunk(frames * width) else {
        return;
    };
    let (head, tail) = chunk.as_slices();
    let mut samples = head.iter().chain(tail.iter());
    for frame in start..start + frames {
        for channel in 0..width {
            if let Some(&sample) = samples.next() {
                out.plane_mut(channel)[frame] = sample;
            }
        }
    }
    chunk.commit_all();
}

/// Where a node keeps the end of its ring while no processor reads it.
///
/// A processor holds the end as a [`Loan`], which gives it back when it is dropped. The
/// processor is dropped on the control side, so the give-back takes a lock that the audio thread
/// never does: `process` touches the loan's value only.
#[derive(Debug)]
pub(crate) struct Home<T>(Arc<Mutex<Option<T>>>);

impl<T> Home<T> {
    /// A home that holds `value`.
    pub(crate) fn with_value(value: T) -> Self {
        Self(Arc::new(Mutex::new(Some(value))))
    }

    /// The value, on loan until the loan is dropped; `None` while a previous loan is alive.
    pub(crate) fn lend(&self) -> Option<Loan<T>> {
        let value = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()?;
        Some(Loan {
            value: Some(value),
            home: Arc::clone(&self.0),
        })
    }
}

/// A value taken from a [`Home`], which it returns to when dropped.
#[derive(Debug)]
pub(crate) struct Loan<T> {
    value: Option<T>,
    home: Arc<Mutex<Option<T>>>,
}

impl<T> Deref for Loan<T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.value
            .as_ref()
            .expect("a loan holds its value until it is dropped")
    }
}

impl<T> DerefMut for Loan<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.value
            .as_mut()
            .expect("a loan holds its value until it is dropped")
    }
}

impl<T> Drop for Loan<T> {
    fn drop(&mut self) {
        let value = self.value.take();
        *self.home.lock().unwrap_or_else(PoisonError::into_inner) = value;
    }
}
