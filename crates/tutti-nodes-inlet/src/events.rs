//! The inlet that plays events a producer writes into a queue.

use crate::error::InletError;
use crate::ring::{Home, Loan};
use rtrb::{Consumer, Producer, RingBuffer};
use std::sync::mpsc::TrySendError;
use tutti_buffers::Float;
use tutti_graph_node::{
    Declaration, EventOutput, EventWriter, FixedRate, Io, Node, PrepareContext, PrepareError,
    Processor,
};
use tutti_rt_metrics::{Counter, CounterWriter, counter};
use tutti_ump::Ump;
use tutti_ump::sender::Record;
use tutti_units::{Frame, Losses, Samples};

/// An event and the frame of the graph's outputs it is due at.
type Due = (Frame, Ump);

/// The producer's end of an [`EventInlet`]'s queue.
///
/// It writes one event at a time and never waits. It can move to another thread, and one thread
/// writes at a time.
#[derive(Debug)]
pub struct EventInletWriter {
    producer: Producer<Due>,
    capacity: usize,
    losses: Counter<Losses>,
}

impl EventInletWriter {
    /// Queues `event` to happen at output frame `frame`.
    ///
    /// Write events in the order of their frames. An event whose frame has already passed, or is
    /// earlier than the one before it, plays as soon as it can and counts as
    /// [`late`](Losses::late) in [`losses`](Self::losses).
    ///
    /// # Errors
    ///
    /// Returns [`TrySendError::Full`] if the queue is full, and [`TrySendError::Disconnected`] if
    /// the node has been dropped. Both give the frame and event back.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::sync::mpsc::TrySendError;
    /// use tutti_nodes_inlet::EventInlet;
    /// use tutti_ump::Ump;
    /// use tutti_units::Frame;
    ///
    /// let (_node, mut writer) = EventInlet::new(1);
    /// writer.push(Frame::new(100), Ump::default())?;
    /// // The queue holds one event.
    /// let full = writer.push(Frame::new(200), Ump::default());
    /// assert!(matches!(full, Err(TrySendError::Full(_))));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn push(&mut self, frame: Frame, event: Ump) -> Result<(), TrySendError<(Frame, Ump)>> {
        if self.producer.is_abandoned() {
            return Err(TrySendError::Disconnected((frame, event)));
        }
        self.producer
            .push((frame, event))
            .map_err(|rtrb::PushError::Full(due)| TrySendError::Full(due))
    }

    /// Returns the number of events the queue holds when full.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Returns the number of events there is room for now.
    #[must_use]
    pub fn remaining_capacity(&self) -> usize {
        self.producer.slots()
    }

    /// Returns how many events were not played as written.
    ///
    /// [`late`](Losses::late) counts events that played after their frame.
    /// [`refused`](Losses::refused) counts events dropped: more than the output could carry, or a
    /// note start beyond the node's [note capacity](EventInlet::with_note_capacity). The counts
    /// only grow.
    #[must_use]
    pub fn losses(&self) -> Losses {
        self.losses.get()
    }
}

/// Plays timed MIDI events that a producer writes, each at its own frame.
///
/// Use it to send notes into the graph from a keyboard, a network or a sequencer of your own. The
/// producer gives each event the output frame it should happen at, so take those frames from the
/// graph. Unlike [`FollowingInlet`](crate::FollowingInlet) it corrects no drift.
///
/// An event later than the current block waits in the queue for its block.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | event output 0 | the events |
///
/// The output can carry twice the queue's capacity of events in any stretch of one largest block.
///
/// # Latency, tail and idle
///
/// The inlet adds no latency and has no tail. It never rests.
///
/// # Removal
///
/// The node remembers the notes it has started. When it is removed, or a wire from it is, it sends
/// a *Note Off* (the key released) for each, and then lifts any of the three holding pedals
/// (damper, Sostenuto, Hold 2) it left down. So no note sticks. Events still in the queue are not
/// played.
///
/// It remembers [`NOTES`](EventInlet::NOTES) notes, or the number given to
/// [`with_note_capacity`](EventInlet::with_note_capacity). A note start beyond that is not played.
///
/// # Preparing it again
///
/// A graph may prepare the node again once the earlier processor is gone. While it is alive,
/// preparing fails with [`InletError::AlreadyPrepared`].
///
/// # Examples
///
/// A note start (*note on*) due 10 frames into the first block, and one that is already late,
/// here by running the node alone, without a graph:
///
/// ```
/// use tutti_nodes_inlet::EventInlet;
/// use tutti_ump::Ump;
/// use tutti_units::{Frame, Samples};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
///
/// let (mut inlet, mut writer) = EventInlet::new(64);
/// let mut rig = NodeRig::<f32>::prepare(&mut inlet, RenderConfig::default())?;
/// let [events] = rig.declaration().event_outputs().indices()?;
///
/// // MIDI 1.0 note on, note 60 (middle C), at frame 1010.
/// writer.push(Frame::new(1010), Ump::masked([0x2090_3C64, 0, 0, 0]))?;
/// # let start = OutputFrame::new(Frame::new(1000), Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), start)?; // the block that starts at frame 1000
///
/// let played = rig.event_output(events).events(Samples::new(64));
/// let at: Vec<_> = played.iter().map(|e| e.offset).collect();
/// assert_eq!(at, [Samples::new(10)]);
///
/// // Due at frame 1000, which has passed: it plays at the start of the next block.
/// writer.push(Frame::new(1000), Ump::masked([0x2090_4064, 0, 0, 0]))?;
/// # let start = OutputFrame::new(Frame::new(1064), Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), start)?;
/// assert_eq!(writer.losses().late, 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct EventInlet {
    capacity: usize,
    notes: usize,
    consumer: Home<Consumer<Due>>,
    losses: Counter<Losses>,
}

impl EventInlet {
    /// The number of notes the node remembers unless told otherwise, 128.
    pub const NOTES: usize = 128;

    /// Creates an event inlet and its writer, with a queue of `capacity` events.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_inlet::EventInlet;
    ///
    /// let (_node, writer) = EventInlet::new(256);
    /// assert_eq!(writer.capacity(), 256);
    /// assert_eq!(writer.remaining_capacity(), 256);
    /// ```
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

    /// Sets how many sounding notes the node can remember, [`NOTES`](Self::NOTES) by default.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_inlet::EventInlet;
    ///
    /// let (node, _writer) = EventInlet::new(256);
    /// let node = node.with_note_capacity(512);
    /// ```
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
        let sent = Record::new(self.notes.min(1 << 20));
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
    sent: Record,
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
            .for_each_release(|off| out.push_at(Samples::ZERO, off).is_ok());
    }

    fn release(&mut self, _: EventOutput, events: &mut EventWriter<'_>) {
        self.sent
            .for_each_release(|off| events.push_at(Samples::ZERO, off).is_ok());
    }
}
