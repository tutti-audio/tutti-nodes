//! The inlet that plays events a producer writes into a ring.

use crate::error::InletError;
use crate::ring::{Home, Loan};
use rtrb::{Consumer, Producer, RingBuffer};
use std::sync::mpsc::TrySendError;
use tutti_buffers::Float;
use tutti_graph_node::{
    Declaration, EventOutput, EventWriter, FixedRate, Io, Node, PrepareContext, PrepareError,
    Processor,
};
use tutti_midi_effects::SentNotes;
use tutti_rt_metrics::{Counter, CounterWriter, counter};
use tutti_ump::Ump;
use tutti_units::{Frame, Losses, Samples};

/// An event and the frame of the graph's outputs it is due at.
type Due = (Frame, Ump);

/// The producer's end of an [`EventInlet`]'s ring.
///
/// It writes one event at a time and never waits: a push that does not fit is refused and the
/// event comes back. It is `Send`; one thread writes at a time.
#[derive(Debug)]
pub struct EventInletWriter {
    producer: Producer<Due>,
    capacity: usize,
    losses: Counter<Losses>,
}

impl EventInletWriter {
    /// Writes `event`, due at `frame` of the graph's outputs.
    ///
    /// Events are written in the order of their frames. An event whose frame is already past when
    /// the node reaches it, or earlier than the event before it, plays at the first frame the block
    /// still has open and counts as [`late`](Losses::late) in [`losses`](Self::losses).
    ///
    /// # Errors
    ///
    /// [`TrySendError::Full`] with the frame and the event when the ring is full, and
    /// [`TrySendError::Disconnected`] with them when the node has been dropped. Nothing waits.
    pub fn push(&mut self, frame: Frame, event: Ump) -> Result<(), TrySendError<(Frame, Ump)>> {
        if self.producer.is_abandoned() {
            return Err(TrySendError::Disconnected((frame, event)));
        }
        self.producer
            .push((frame, event))
            .map_err(|rtrb::PushError::Full(due)| TrySendError::Full(due))
    }

    /// The events the ring holds when it is full.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// The events the ring has room for now.
    #[must_use]
    pub fn remaining_capacity(&self) -> usize {
        self.producer.slots()
    }

    /// The events that were not played as written, cumulative and never reset on read: those
    /// [`late`](Losses::late), and those the graph's event port [`refused`](Losses::refused)
    /// past its rate, or that are Note Ons past the node's note capacity.
    #[must_use]
    pub fn losses(&self) -> Losses {
        self.losses.get()
    }
}

/// A node that plays the events a producer writes into a ring, each at its frame.
///
/// # Ports
///
/// One event output, of a rate of twice the ring's capacity in any window of the largest block
/// (a window can span two calls, each of which plays at most the ring's capacity), and no input.
///
/// # The ring
///
/// The ring holds the capacity given to [`new`](Self::new), in events. In each block the node plays
/// the events the ring holds whose frame is before the block's end, at the offset of their frame
/// in the block (the frame is of the graph's outputs, as [`Io::output_frame`] counts), and leaves
/// the rest for a later block. There is no drift correction: an event is placed by its frame, which
/// is the producer's to take from the graph's clock.
///
/// # Late events and refusals
///
/// An event whose frame is before the block starts, or before the offset of the event placed
/// ahead of it, plays at the earliest offset still open and counts as late. An event the port's
/// rate refuses is dropped and counts as refused: both are in [`EventInletWriter::losses`].
///
/// # Removal
///
/// The node keeps the notes it played, [`NOTES`](EventInlet::NOTES) of them unless made
/// [`with_note_capacity`](EventInlet::with_note_capacity), and asks the graph for a final call: a
/// removed wire out of it, and its own removal, give a Note Off in the Note On's protocol for
/// each ([`SentNotes`] has the rules), and then the
/// damper, Sostenuto and Hold 2 pedals it played and left down are lifted. A Note On past that capacity is not played, and counts as
/// refused. An event still in the ring is not played by the final call.
///
/// # Latency, tail and idle
///
/// No latency. The node never reports idle, for the reason of [`Inlet`](crate::Inlet). A ring has
/// one reader at a time: a `prepare` after the previous processor is dropped takes it again, and one while that processor is alive is refused with [`InletError::AlreadyPrepared`].
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_inlet::EventInlet;
/// use tutti_ump::Ump;
/// use tutti_units::Frame;
///
/// let (mut inlet, mut writer) = EventInlet::new(64);
/// writer.push(Frame::new(10), Ump::default()).unwrap();
///
/// let (declaration, _processor) = prepare_alone::<f32>(&mut inlet, &RenderConfig::default())?;
/// assert_eq!(declaration.event_outputs().len(), 1);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct EventInlet {
    capacity: usize,
    notes: usize,
    consumer: Home<Consumer<Due>>,
    losses: Counter<Losses>,
}

impl EventInlet {
    /// The notes the node keeps at once unless it is made with another number.
    pub const NOTES: usize = 128;

    /// An inlet over a ring of `capacity` events, and the writer the producer holds.
    #[must_use]
    pub fn new(capacity: usize) -> (Self, EventInletWriter) {
        let (producer, consumer) = RingBuffer::new(capacity);
        let (_, reading) = counter::<Losses>();
        let node = Self {
            capacity,
            notes: Self::NOTES,
            consumer: Home::with_value(consumer),
            losses: reading.clone(),
        };
        let writer = EventInletWriter {
            producer,
            capacity,
            losses: reading,
        };
        (node, writer)
    }

    /// The node keeping `notes` notes it played ([`NOTES`](Self::NOTES) without this).
    #[must_use]
    pub fn with_note_capacity(mut self, notes: usize) -> Self {
        self.notes = notes;
        self
    }
}

impl<F: Float> Node<F> for EventInlet {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let (Some(consumer), Some(losses)) = (self.consumer.lend(), self.losses.reopen()) else {
            return Err(PrepareError::failed(InletError::AlreadyPrepared));
        };
        let rate = u32::try_from(self.capacity.saturating_mul(2))
            .ok()
            .and_then(FixedRate::new)
            .unwrap_or(FixedRate::MAX);
        let mut ports = Declaration::new();
        let out = ports.event_output(rate);
        // The largest rate an output can declare.
        let sent = SentNotes::new(self.notes.min(1 << 20));
        let releases = u32::try_from(sent.max_releases())
            .ok()
            .and_then(FixedRate::new)
            .unwrap_or(FixedRate::MAX);
        ports.set_final_call(releases);
        Ok((
            ports,
            Box::new(EventProcessor {
                consumer,
                losses,
                out,
                sent,
            }),
        ))
    }
}

struct EventProcessor {
    consumer: Loan<Consumer<Due>>,
    losses: CounterWriter<Losses>,
    out: EventOutput,
    sent: SentNotes,
}

impl<F: Float> Processor<F> for EventProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let start = io.output_frame();
        let end = start + io.block_frames();
        let mut out = io.event_output(self.out);
        let mut floor = Samples::ZERO;
        let (mut late, mut refused) = (0, 0);
        while let Ok(&(frame, event)) = self.consumer.peek() {
            if frame >= end {
                break;
            }
            let _ = self.consumer.pop();
            let asked = frame.checked_samples_since(start).unwrap_or(Samples::ZERO);
            let offset = asked.max(floor);
            if offset > asked || frame < start {
                late += 1;
            }
            let taken = self
                .sent
                .send(event, |event| out.push_at(offset, event).is_ok());
            if taken {
                floor = offset;
            } else {
                refused += 1;
            }
        }
        if late > 0 {
            self.losses.add(Losses::late(late));
        }
        if refused > 0 {
            self.losses.add(Losses::refused(refused));
        }
    }

    fn end(&mut self, io: &mut Io<'_, '_, F>) {
        let mut out = io.event_output(self.out);
        self.sent
            .releases(|off| out.push_at(Samples::ZERO, off).is_ok());
    }

    fn release(&mut self, _: EventOutput, events: &mut EventWriter<'_>) {
        self.sent
            .releases(|off| events.push_at(Samples::ZERO, off).is_ok());
    }
}
