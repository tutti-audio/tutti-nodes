//! The inlet that plays events a producer writes into a queue.

use crate::error::InletError;
use crate::ring::{Home, Loan};
use rtrb::{Consumer, Producer, RingBuffer};
use std::num::NonZeroUsize;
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

/// What a writer queues.
#[derive(Clone, Copy, Debug)]
enum Queued {
    /// An event to play.
    Event(Ump),
    /// The end of what the writer's earlier events left sounding.
    EndNotes,
}

/// What a writer queues and the frame of the graph's outputs it is due at.
type Due = (Frame, Queued);

/// The producer's end of one of an [`EventInlet`]'s queues.
///
/// Each source of MIDI, such as a keyboard, takes a writer of its own, so that
/// [`end_notes`](Self::end_notes) ends what that source left sounding and no more. It writes one
/// event at a time and never waits. It can move to another thread, and one thread writes at a
/// time.
///
/// Dropping the writer ends its notes and pedals once its queue is played.
#[derive(Debug)]
pub struct EventInletWriter {
    /// One slot more than `capacity`: the last free one is for [`Queued::EndNotes`].
    producer: Producer<Due>,
    capacity: usize,
    losses: Counter<Losses>,
    /// Whether an event was queued since the last [`Queued::EndNotes`].
    has_queued_since_end: bool,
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
        // The last free slot stays free, for `end_notes`.
        if self.producer.slots() <= 1 {
            return Err(TrySendError::Full((frame, event)));
        }
        self.producer
            .push((frame, Queued::Event(event)))
            .map_err(|_| TrySendError::Full((frame, event)))?;
        self.has_queued_since_end = true;
        Ok(())
    }

    /// Ends the notes and pedals this writer has started, at output frame `frame`, after what it
    /// has queued.
    ///
    /// Call it when the source goes away, such as a keyboard that is unplugged. The node sends a
    /// *Note Off* (the key released) for each note this writer's events left sounding, then lifts
    /// each holding pedal (damper, Sostenuto, Hold 2) they left down. The notes of the other
    /// writers go on.
    ///
    /// It cannot fail: the queue keeps one slot for it, so it works with the queue full. With
    /// nothing queued since the last call, or with the node dropped, it does nothing. A frame that
    /// has passed means as soon as the queued events are played.
    ///
    /// The writer can be used again at once, for another source too, and starts with no notes.
    /// Events written after this call play after the end; one with a frame earlier than `frame`
    /// plays at `frame` and counts as [`late`](Losses::late). The [`losses`](Self::losses) are
    /// the writer's and go on counting, so for the losses of one source take the difference
    /// since it began.
    ///
    /// The ends go out within the output's rate, which is twice the capacity of every queue in any
    /// stretch of one largest block, so with a small queue they can take several blocks. The *Note
    /// Offs* go first, the oldest note first, then the pedal lifts. What the output cannot take is
    /// offered again at the start of each following block, before any event of that block, and
    /// nothing more of this writer's queue plays until all are sent. The other writers' events go
    /// on, as far as the rate has room.
    ///
    /// Two writers that sound the same key on the same channel and Group sound one key on the
    /// instrument: MIDI cannot tell them apart, so ending one stops the key for both. The same
    /// holds for a pedal of one channel. Give the sources different channels or Groups to keep
    /// them apart.
    ///
    /// # Examples
    ///
    /// See [`EventInlet::with_writers`].
    pub fn end_notes(&mut self, frame: Frame) {
        if !self.has_queued_since_end || self.producer.is_abandoned() {
            return;
        }
        // `push` leaves a slot free, and only this call fills it.
        self.has_queued_since_end = self.producer.push((frame, Queued::EndNotes)).is_err();
    }

    /// Gives up `refused`, an event that [`push`](Self::push) refused and that will not be sent
    /// again, at output frame `frame`.
    ///
    /// If it can end a note or lift a pedal ([`Message::can_release`]), such as a *Note Off*,
    /// this does what [`end_notes(frame)`](Self::end_notes) does, so that no note sticks. It ends
    /// all of this writer's notes and pedals, since the full queue has no room to say which.
    /// Any other event is given up with nothing done. `push` never does this by itself: an event
    /// it gives back may still be sent later.
    ///
    /// Nothing counts the event given up. [`losses`](Self::losses) are of what was queued, so
    /// count it yourself.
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
    /// // MIDI 1.0 note on and note off of note 60.
    /// writer.push(Frame::new(0), Ump::masked([0x2090_3C64, 0, 0, 0]))?;
    /// let off = Ump::masked([0x2080_3C40, 0, 0, 0]);
    /// if let Err(TrySendError::Full((frame, event))) = writer.push(Frame::new(100), off) {
    ///     // The queue is full. The note ends at frame 100 all the same.
    ///     writer.give_up(frame, event);
    /// }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// [`Message::can_release`]: tutti_ump::Message::can_release
    pub fn give_up(&mut self, frame: Frame, refused: Ump) {
        if refused.decode().is_ok_and(|message| message.can_release()) {
            self.end_notes(frame);
        }
    }

    /// Returns the number of events the queue holds when full.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Returns the number of events there is room for now.
    ///
    /// An [`end_notes`](Self::end_notes) still in the queue takes the room of one event.
    #[must_use]
    pub fn remaining_capacity(&self) -> usize {
        self.producer.slots().saturating_sub(1)
    }

    /// Returns how many of this writer's events were not played as written.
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

impl Drop for EventInletWriter {
    fn drop(&mut self) {
        // Frame 0 has passed: the end follows the queued events at once.
        self.end_notes(Frame::new(0));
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
/// # Writers
///
/// [`new`](EventInlet::new) makes one writer. [`with_writers`](EventInlet::with_writers) makes
/// several, one for each source, each with a queue, a record of its sounding notes and a count of
/// its losses. The node plays the queues merged by frame: of events due at the same frame, the
/// writer with the lower index goes first, and each queue plays in its own order. An event counts
/// as late by its own frame and the events before it in its own queue, never by another writer's.
///
/// A writer's [`end_notes`](EventInletWriter::end_notes), and dropping it, end the notes and
/// pedals of that writer alone.
///
/// MIDI has no notion of a writer, so what two of them send on one channel meets at the
/// instrument (see [`end_notes`](EventInletWriter::end_notes)). A System Exclusive message of
/// several packets (*SysEx 7*) takes several events. A receiver drops it if a packet of another
/// kind of the same Group (System Real Time apart) falls between them, and two such messages at
/// once on one Group can be lost or joined into one wrong message. Give sources that send them
/// different Groups.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | event output 0 | the events |
///
/// In any stretch of one largest block the output can carry twice the capacity of every queue.
/// An event past that is dropped and counted as [`refused`](Losses::refused) on its writer; an
/// end that a writer asked for and that is past it is sent later (see
/// [`end_notes`](EventInletWriter::end_notes)).
///
/// When the node is removed, its final call has room for what ends the notes and pedals of every
/// writer: for each, its note capacity and 768 pedal lifts. Both numbers stop growing at
/// [`FixedRate::MAX`](tutti_graph_node::FixedRate::MAX).
///
/// # Latency, tail and idle
///
/// The inlet adds no latency and has no tail. It never rests.
///
/// # Removal
///
/// The node remembers the notes each writer has started. When it is removed, or a wire from it
/// is, it sends a *Note Off* (the key released) for each, and then lifts any of the three holding
/// pedals (damper, Sostenuto, Hold 2) left down. So no note sticks. Events still in a queue are not
/// played.
///
/// For each writer it remembers [`NOTES`](EventInlet::NOTES) notes, or the number given to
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
    writers: usize,
    notes: usize,
    /// The queues, one for each writer, lent to the processor as one.
    queues: Home<Box<[Queue]>>,
}

/// The node's end of one writer's queue.
#[derive(Debug)]
struct Queue {
    consumer: Consumer<Due>,
    losses: CounterWriter<Losses>,
}

/// A queue of `capacity` events and its writer.
fn queue(capacity: usize) -> (Queue, EventInletWriter) {
    let (producer, consumer) = RingBuffer::new(capacity.saturating_add(1));
    let (losses, reading) = counter::<Losses>();
    let writer = EventInletWriter {
        producer,
        capacity,
        losses: reading,
        has_queued_since_end: false,
    };
    (Queue { consumer, losses }, writer)
}

impl EventInlet {
    /// The number of notes the node remembers for each writer unless told otherwise, 128.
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
        let (queue, writer) = queue(capacity);
        (Self::from_queues(capacity, Box::new([queue])), writer)
    }

    /// Creates an event inlet with `count` writers, each with a queue of `capacity` events of its
    /// own.
    ///
    /// The number of writers is fixed here, since the node takes no new queue once it runs. Choose
    /// it with room to spare for sources plugged in later. A source that goes away calls
    /// [`end_notes`](EventInletWriter::end_notes), and its writer is then free for the next one.
    /// The writers are yours, so you know when all are in use: then tell your user, or let two
    /// sources share a writer, whose `end_notes` ends the notes of both.
    ///
    /// One more writer costs, with the default [`NOTES`](Self::NOTES), about 58 kB at a
    /// capacity of 256:
    ///
    /// - its queue, 32 bytes for each of `capacity + 1` slots (8 kB);
    /// - its record of notes, about 4.5 kB;
    /// - its share of the output, `2 * capacity` events of rate (16 kB) and 896 of the final
    ///   call (128 notes and 768 pedal lifts, 29 kB), for which the graph sets room aside at 32
    ///   bytes an event.
    ///
    /// The nodes after the inlet are sized by its rate, so they grow by the writer's
    /// `2 * capacity` events too.
    ///
    /// # Examples
    ///
    /// Two keyboards play one instrument, and one is unplugged:
    ///
    /// ```
    /// use std::num::NonZeroUsize;
    /// use tutti_nodes_inlet::EventInlet;
    /// use tutti_ump::Ump;
    /// use tutti_units::{Frame, Samples};
    /// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
    ///
    /// let two = NonZeroUsize::new(2).unwrap();
    /// let (mut inlet, mut keyboards) = EventInlet::with_writers(two, 64);
    /// let mut rig = NodeRig::<f32>::prepare(&mut inlet, RenderConfig::default())?;
    /// let [events] = rig.declaration().event_outputs().indices()?;
    ///
    /// // Each holds a key down: note 60 on one, note 64 on the other.
    /// keyboards[0].push(Frame::new(0), Ump::masked([0x2090_3C64, 0, 0, 0]))?;
    /// keyboards[1].push(Frame::new(0), Ump::masked([0x2090_4064, 0, 0, 0]))?;
    /// # let start = OutputFrame::new(Frame::new(0), Alignment::ZERO, Arrival::ZERO);
    /// rig.run(Samples::new(64), start)?;
    ///
    /// // The first is unplugged at frame 70: only its note ends.
    /// keyboards[0].end_notes(Frame::new(70));
    /// # let start = OutputFrame::new(Frame::new(64), Alignment::ZERO, Arrival::ZERO);
    /// rig.run(Samples::new(64), start)?;
    /// let played = rig.event_output(events).events(Samples::new(64));
    /// let ends: Vec<_> = played.iter().map(|e| (e.offset, e.value.words()[0])).collect();
    /// assert_eq!(ends, [(Samples::new(6), 0x2080_3C40)]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn with_writers(count: NonZeroUsize, capacity: usize) -> (Self, Vec<EventInletWriter>) {
        let (queues, writers): (Vec<_>, Vec<_>) = (0..count.get()).map(|_| queue(capacity)).unzip();
        (
            Self::from_queues(capacity, queues.into_boxed_slice()),
            writers,
        )
    }

    fn from_queues(capacity: usize, queues: Box<[Queue]>) -> Self {
        Self {
            capacity,
            writers: queues.len(),
            notes: Self::NOTES,
            queues: Home::with_value(queues),
        }
    }

    /// Sets how many sounding notes the node can remember for each writer,
    /// [`NOTES`](Self::NOTES) by default.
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
        let Some(queues) = self.queues.lend() else {
            return Err(PrepareError::failed(InletError::AlreadyPrepared));
        };
        let sources: Box<[Source]> = (0..self.writers)
            .map(|_| Source {
                sent: Record::new(self.notes.min(1 << 20)),
                is_ending: false,
                floor: Samples::ZERO,
                queued: 0,
                late: 0,
                refused: 0,
            })
            .collect();
        let ends = sources
            .iter()
            .fold(0_usize, |n, s| n.saturating_add(s.sent.max_releases()));
        let queued = self.capacity.saturating_mul(self.writers);
        let mut ports = Declaration::new();
        let out = ports.event_output(rate(queued.saturating_mul(2)));
        ports.set_final_call(rate(ends));
        Ok((
            ports,
            Box::new(EventProcessor {
                queues,
                sources,
                out,
            }),
        ))
    }
}

/// `events` as a port's rate, at most the largest one.
fn rate(events: usize) -> FixedRate {
    u32::try_from(events)
        .ok()
        .and_then(FixedRate::new)
        .unwrap_or(FixedRate::MAX)
}

/// What the processor keeps for one writer.
struct Source {
    /// The notes and pedals its events left sounding.
    sent: Record,
    /// Whether the output has yet to take some of an end of its notes. Its queue waits meanwhile.
    is_ending: bool,
    /// The offset of the last thing taken from its queue in this block.
    floor: Samples,
    /// How many of its queue's entries this block may still take.
    queued: usize,
    /// The losses of this block.
    late: u64,
    refused: u64,
}

impl Source {
    /// Offers the output, at `offset`, what ends every note and pedal of this writer.
    fn end_notes(&mut self, offset: Samples, out: &mut EventWriter<'_>) {
        self.sent.release(|off| out.push_at(offset, off).is_ok());
        self.is_ending = self.sent.release_count() > 0;
    }
}

struct EventProcessor {
    queues: Loan<Box<[Queue]>>,
    /// One for each queue, in the same order.
    sources: Box<[Source]>,
    out: EventOutput,
}

impl EventProcessor {
    /// The next entry due before `end`, as the index of its writer and its offset: the earliest,
    /// and of equal ones the writer with the lower index.
    fn next(&mut self, start: Frame, end: Frame) -> Option<(usize, Samples)> {
        let mut next: Option<(usize, Samples)> = None;
        let queues = self.queues.iter_mut().zip(&self.sources);
        for (index, (queue, source)) in queues.enumerate() {
            if source.is_ending || source.queued == 0 {
                continue;
            }
            let Ok(&(frame, _)) = queue.consumer.peek() else {
                continue;
            };
            if frame >= end {
                continue;
            }
            let asked = frame.checked_samples_since(start).unwrap_or(Samples::ZERO);
            let offset = asked.max(source.floor);
            if next.is_none_or(|(_, earliest)| offset < earliest) {
                next = Some((index, offset));
            }
        }
        next
    }
}

impl<F: Float> Processor<F> for EventProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let start = io.output_frame();
        let end = start + io.block_frames();
        let mut out = io.event_output(self.out);
        for (queue, source) in self.queues.iter().zip(&mut self.sources) {
            source.floor = Samples::ZERO;
            // What a writer queues during the block waits for the next, so that the offsets
            // never go back and the block ends.
            source.queued = queue.consumer.slots();
            if source.is_ending {
                source.end_notes(Samples::ZERO, &mut out);
            }
        }
        while let Some((index, offset)) = self.next(start, end) {
            let source = &mut self.sources[index];
            let Ok((frame, queued)) = self.queues[index].consumer.pop() else {
                break;
            };
            source.queued -= 1;
            source.floor = offset;
            match queued {
                Queued::Event(event) => {
                    let asked = frame.checked_samples_since(start).unwrap_or(Samples::ZERO);
                    if offset > asked || frame < start {
                        source.late += 1;
                    }
                    let taken = source
                        .sent
                        .send(event, |event| out.push_at(offset, event).is_ok());
                    if !taken {
                        source.refused += 1;
                    }
                }
                Queued::EndNotes => source.end_notes(offset, &mut out),
            }
        }
        for (queue, source) in self.queues.iter_mut().zip(&mut self.sources) {
            let late = std::mem::take(&mut source.late);
            if late > 0 {
                queue.losses.add(Losses::late(late));
            }
            let refused = std::mem::take(&mut source.refused);
            if refused > 0 {
                queue.losses.add(Losses::refused(refused));
            }
        }
    }

    fn end(&mut self, io: &mut Io<'_, '_, F>) {
        let mut out = io.event_output(self.out);
        for source in &self.sources {
            source
                .sent
                .for_each_release(|off| out.push_at(Samples::ZERO, off).is_ok());
        }
    }

    fn release(&mut self, _: EventOutput, events: &mut EventWriter<'_>) {
        for source in &self.sources {
            source
                .sent
                .for_each_release(|off| events.push_at(Samples::ZERO, off).is_ok());
        }
    }
}
