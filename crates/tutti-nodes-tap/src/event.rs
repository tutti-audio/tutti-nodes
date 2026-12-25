//! The event tap: a node that copies its events into a ring.

use crate::Pull;
use rtrb::{Consumer, Producer, RingBuffer};
use std::fmt;
use tutti_buffers::Float;
use tutti_graph_node::{
    Declaration, EventInput, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::Handoff;
use tutti_rt_metrics::{Counter, CounterWriter, counter};
use tutti_rt_notify::Notifier;
use tutti_rt_slot::SlotReceiver;
use tutti_ump::Ump;
use tutti_units::{Frame, Losses};

/// An event read from an [`EventTapReader`], with the output frame it came out at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TapEvent {
    /// The output frame of the event: the block's output frame and the event's offset in it.
    pub frame: Frame,
    /// The event.
    pub event: Ump,
}

/// A tap over events: the node that copies the events at its input into a ring and has no
/// output, and the reader that drains the ring. Wire a MIDI output to it to take MIDI out of the
/// graph.
///
/// # Ports
///
/// The declaration is one event input and nothing else.
///
/// # What the ring holds
///
/// Every event is copied in order with the output frame it comes out at. A full ring refuses the
/// newest events: the first event it has no room for and every event after it in the block are
/// lost, counted in [`EventTapReader::losses`] as `lost`.
///
/// # Latency, tail and idle
///
/// The tap adds no latency. It never reports idle, so no block of events is skipped.
///
/// A tap has one processor at a time: `prepare` is refused while the processor of an earlier
/// `prepare` is alive. Once that processor drops, `prepare` hands the same ring to a new one and
/// the reader goes on.
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_tap::EventTap;
///
/// let (mut tap, reader) = EventTap::<f32>::new(256);
/// let (declaration, _processor) = prepare_alone(&mut tap, &RenderConfig::default())?;
/// assert_eq!(declaration.event_inputs().len(), 1);
/// assert_eq!(reader.losses().lost, 0);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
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
    /// A tap whose ring holds `capacity` events (at least one), and the reader of it.
    #[must_use]
    pub fn new(capacity: usize) -> (Self, EventTapReader) {
        let (events, drain) = RingBuffer::new(capacity.max(1));
        let (lost, losses) = counter::<Losses>();
        let tap = Self {
            writer: Handoff::new(Writer { events, lost }),
            notifier: None,
            float: std::marker::PhantomData,
        };
        (
            tap,
            EventTapReader {
                events: drain,
                losses,
            },
        )
    }

    /// The tap notifying `notifier` after each block that had events, for an app that would rather
    /// be woken than call [`pull`](EventTapReader::pull) regularly. Two blocks before the app wakes
    /// notify once, so an app pulls until the ring is empty. The end of the tap is not notified.
    #[must_use]
    pub fn with_notify(mut self, notifier: Notifier) -> Self {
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
    events: Producer<TapEvent>,
    lost: CounterWriter<Losses>,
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
            if lost > 0
                || w.events
                    .push(TapEvent {
                        frame,
                        event: *event,
                    })
                    .is_err()
            {
                lost += 1;
            }
        }
        if lost > 0 {
            w.lost.add(Losses::lost(lost));
        }
        // After the events are in the ring, so that an app that is woken finds them.
        if any && let Some(notifier) = &self.notifier {
            notifier.notify();
        }
    }
}

/// The reading end of the ring of an [`EventTap`]; its reads never wait.
pub struct EventTapReader {
    events: Consumer<TapEvent>,
    losses: Counter<Losses>,
}

impl fmt::Debug for EventTapReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventTapReader").finish_non_exhaustive()
    }
}

impl EventTapReader {
    /// The oldest event in the ring.
    pub fn pull(&mut self) -> Pull<TapEvent> {
        // A tap gone is read before the ring, so an event written before it went is read.
        let abandoned = self.events.is_abandoned();
        match self.events.pop() {
            Ok(event) => Pull::Ready(event),
            Err(_) if abandoned => Pull::Ended,
            Err(_) => Pull::Starved,
        }
    }

    /// The events refused by the full ring since the tap was made, as `lost`: cumulative, never
    /// reset by a read.
    #[must_use]
    pub fn losses(&self) -> Losses {
        self.losses.get()
    }
}
