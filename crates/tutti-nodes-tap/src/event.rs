//! The event tap: a node that copies its events into a queue.

use crate::Pull;
use rtrb::{Consumer, Producer, RingBuffer};
use std::fmt;
use std::sync::atomic::{Ordering, fence};
use tutti_buffers::Float;
use tutti_graph_controls::Handoff;
use tutti_graph_node::{
    Declaration, EventInput, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_rt_metrics::{Counter, CounterWriter, Gauge, GaugeWriter, counter, gauge};
use tutti_rt_notify::Notifier;
use tutti_rt_slot::SlotReceiver;
use tutti_ump::Ump;
use tutti_units::{Frame, Losses};

/// An event read from an [`EventTapReader`], with the output frame at which it happens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TapEvent {
    /// The output frame of the event, exact to the sample.
    pub frame: Frame,
    /// The event, a *Universal MIDI Packet*: one MIDI message.
    pub event: Ump,
}

/// What an [`EventTapReader`] gives, in the order it happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TapItem {
    /// An event.
    Event(TapEvent),
    /// Events from the frame `from` on were lost to a full queue.
    Lost {
        /// The frame of the first one lost.
        from: Frame,
    },
}

/// Takes events out of the graph: copies each one wired into it to a queue that your program reads.
///
/// An *event* is a timed MIDI message, such as the start of a note. Wire a node's event output to
/// the tap to send its notes to a device, or to record them. For sound, use
/// [`AudioTap`](crate::AudioTap).
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | event input 0 | the events |
///
/// It has no outputs.
///
/// # What is queued
///
/// Events are queued in order, each with its output frame. When the queue is full, events are lost:
/// the queue then says [`TapItem::Lost`] with the frame of the first one, in its place among the
/// events, and [`EventTapReader::losses`] counts them. After the queue has said a loss, it says the
/// next one only once an event has been queued since. It keeps one place beyond its capacity to say
/// it, and an unread [`TapItem::Lost`] takes a place of the capacity.
///
/// [`EventTapReader::end_frame`] is how far the tap has come: once [`pull`](EventTapReader::pull)
/// answers [`Pull::Ended`], it is where the tap ended.
///
/// # Latency, tail and idle
///
/// The tap adds no latency and has no tail. It never rests.
///
/// # Preparing it again
///
/// A graph may prepare a node more than once. Preparing fails while the processor from the earlier
/// time is still alive. After it is gone, the new one writes to the same queue, and the reader
/// carries on.
///
/// # Examples
///
/// A *note on* (a key pressed) 5 samples into a block, here by running the node alone, without a
/// graph:
///
/// ```
/// use tutti_events::Timed;
/// use tutti_nodes_tap::{EventTap, Pull, TapItem};
/// use tutti_ump::Ump;
/// use tutti_units::{Frame, Samples};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
///
/// let (mut tap, mut reader) = EventTap::<f32>::new(64);
///
/// let mut rig = NodeRig::prepare(&mut tap, RenderConfig::default())?;
/// let [events] = rig.declaration().event_inputs().indices()?;
///
/// // MIDI 1.0 note on: note 60 (middle C), velocity (how hard) 100.
/// let note_on = Ump::masked([0x2090_3C64, 0, 0, 0]);
/// let mut block = rig.event_input_mut(events).events_mut(Samples::new(64));
/// block.push(Timed::new(Samples::new(5), note_on))?;
/// # let start = OutputFrame::new(Frame::new(1000), Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), start)?; // the block that starts at frame 1000
///
/// let Pull::Ready(TapItem::Event(heard)) = reader.pull() else {
///     panic!("one event was queued");
/// };
/// assert_eq!(heard.frame, Frame::new(1005));
/// assert_eq!(heard.event, note_on);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct EventTap<F> {
    writer: Handoff<Writer>,
    notifier: Option<Notifier>,
    float: std::marker::PhantomData<fn() -> F>,
}

impl<F> fmt::Debug for EventTap<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventTap").finish_non_exhaustive()
    }
}

impl<F: Float> EventTap<F> {
    /// Creates an event tap and its reader, with a queue of `capacity` events, and at least one.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_tap::EventTap;
    ///
    /// let (_node, reader) = EventTap::<f32>::new(256);
    /// assert_eq!(reader.losses().lost, 0);
    /// ```
    #[must_use]
    pub fn new(capacity: usize) -> (Self, EventTapReader) {
        let (events, drain) = RingBuffer::new(capacity.max(1).saturating_add(1));
        let (lost, losses) = counter::<Losses>();
        let (end, ends) = gauge::<u64>(0);
        let tap = Self {
            writer: Handoff::new(Writer {
                events,
                lost,
                end,
                is_losing: false,
            }),
            notifier: None,
            float: std::marker::PhantomData,
        };
        (
            tap,
            EventTapReader {
                events: drain,
                losses,
                end: ends,
            },
        )
    }

    /// Makes the tap wake your program when events arrive, so that you need not poll.
    ///
    /// The notifier, from the crate `tutti-rt-notify`, is notified after each block that had
    /// events. Several blocks can lead to one wake-up, so read until the queue is empty. The end of
    /// the tap is not notified.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_tap::EventTap;
    /// use tutti_rt_notify::Notifiers;
    ///
    /// // The tick wakes the waiting tasks; run it on your async runtime or a thread.
    /// let (notifiers, _tick) = Notifiers::new();
    /// let (notifier, _listener) = notifiers.notifier();
    /// let (tap, _reader) = EventTap::<f32>::new(256);
    /// let tap = tap.with_notifier(notifier);
    /// // Add `tap` to the graph, then wait on `_listener.notified()` and read.
    /// ```
    #[must_use]
    pub fn with_notifier(mut self, notifier: Notifier) -> Self {
        self.notifier = Some(notifier);
        self
    }
}

impl<F: Float> Node<F> for EventTap<F> {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let slot = self.writer.lend(|_| {}).map_err(PrepareError::failed)?;
        let mut ports = Declaration::new();
        let input = ports.event_input();
        let notifier = self.notifier.clone();
        Ok((
            ports,
            Box::new(Tap {
                input,
                slot,
                notifier,
            }),
        ))
    }
}

struct Writer {
    events: Producer<TapItem>,
    lost: CounterWriter<Losses>,
    /// One past the last frame whose events are in the queue or lost.
    end: GaugeWriter<u64>,
    /// The queue has been told of the loss that goes on.
    is_losing: bool,
}

struct Tap {
    input: EventInput,
    slot: SlotReceiver<Writer>,
    notifier: Option<Notifier>,
}

impl<F: Float> Processor<F> for Tap {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let Some(w) = self.slot.receive(|_| {}, |_, _| {}) else {
            return;
        };
        let start = io.output_frame();
        let mut lost = 0u64;
        let mut any = false;
        for (frame, event) in io.event_input(self.input).stamped(start) {
            any = true;
            // After a refusal the rest of the block is refused, so the ring never holds an
            // event newer than one it refused.
            // The last place in the queue is kept for saying that something was lost.
            if lost == 0 && w.events.slots() > 1 {
                let item = TapItem::Event(TapEvent {
                    frame,
                    event: *event,
                });
                if w.events.push(item).is_ok() {
                    w.is_losing = false;
                    continue;
                }
            }
            if !w.is_losing {
                w.is_losing = w.events.push(TapItem::Lost { from: frame }).is_ok();
            }
            lost += 1;
        }
        if lost > 0 {
            w.lost.add(Losses::lost(lost));
        }
        w.end.set((start + io.block_frames()).get());
        // After the events are in the ring, so that an app that is woken finds them.
        if any && let Some(notifier) = &self.notifier {
            notifier.notify();
        }
    }
}

/// The reading end of an [`EventTap`]. No call on it waits.
pub struct EventTapReader {
    events: Consumer<TapItem>,
    losses: Counter<Losses>,
    end: Gauge<u64>,
}

impl fmt::Debug for EventTapReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventTapReader").finish_non_exhaustive()
    }
}

impl EventTapReader {
    /// Takes the oldest item from the queue.
    ///
    /// See [`Pull`] for what the three answers mean.
    pub fn pull(&mut self) -> Pull<TapItem> {
        // A tap gone is read before the ring, so an event written before it went is read.
        let abandoned = self.events.is_abandoned();
        // `is_abandoned` is a relaxed load: with this, what was written before the tap went is
        // seen.
        fence(Ordering::Acquire);
        match self.events.pop() {
            Ok(event) => Pull::Ready(event),
            Err(_) if abandoned => Pull::Ended,
            Err(_) => Pull::Starved,
        }
    }

    /// Returns the frame up to which every event has been queued or lost, or `None` before the
    /// first block.
    ///
    /// To know that all up to a frame has been read, call this before draining: once
    /// [`pull`](Self::pull) has then answered [`Pull::Starved`], every event before the frame
    /// returned here has been pulled or said lost.
    #[must_use]
    pub fn end_frame(&self) -> Option<Frame> {
        match self.end.get() {
            0 => None,
            end => Some(Frame::new(end)),
        }
    }

    /// Returns how many events were lost to a full queue since the tap was made.
    ///
    /// The count is in the `lost` field, only grows, and is not reset by reading it.
    #[must_use]
    pub fn losses(&self) -> Losses {
        self.losses.get()
    }
}
