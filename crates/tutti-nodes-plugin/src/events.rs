//! What happens to a plugin: [`PluginEvent`], and [`PluginEvents`] for one in a server.

use std::collections::VecDeque;
use std::fmt;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};
use tutti_graph_node::NodeKey;

use tutti_plugin::param::ParamId;
use tutti_plugin::server::Exit;
use tutti_plugin::server::WaitTimeoutError;
use tutti_plugin::server::futures_core::Stream;
use tutti_plugin::{EditKind, Error, ErrorKind, Notice};
use tutti_rt_lock::{Condvar, Mutex};
use tutti_rt_metrics::SharedCounterWriter;
use tutti_units::{Latency, Losses};

/// The parameters that kept the value your app set, while the plugin had another.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewerWrites {
    pub(crate) ids: Vec<ParamId>,
}

impl NewerWrites {
    /// Returns the parameters, in the order of their ids.
    pub fn iter(&self) -> impl Iterator<Item = ParamId> + '_ {
        self.ids.iter().copied()
    }

    /// Returns whether the parameter `id` kept the value you set.
    #[must_use]
    pub fn contains(&self, id: ParamId) -> bool {
        self.ids.contains(&id)
    }

    /// Returns their number.
    #[must_use]
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    /// Returns whether every parameter has the plugin's value.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }
}

/// Something that happened to a plugin, which you may want to know.
///
/// Most events only inform: what the node had to do is done, and you need the ones your app shows
/// or keeps. Three ask something of you:
///
/// - [`NeedsNewNode`](Self::NeedsNewNode): the node is silent until you replace it with a new one
///   from [`HostedPlugin::node`](crate::HostedPlugin::node), and wire that.
/// - [`NeedsReload`](Self::NeedsReload): call
///   [`HostedPlugin::reload`](crate::HostedPlugin::reload).
/// - [`Ended`](Self::Ended): the plugin is silent until you reload it, which puts it in another
///   server. A plugin you handed over cannot be reloaded: load it again.
///
/// Of the others, [`NodeSilenced`](Self::NodeSilenced) says that you have a node too many, and
/// after [`Failed`](Self::Failed) the plugin is silent if
/// [`HostedPlugin::state`](crate::HostedPlugin::state) says that it ended.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum PluginEvent {
    /// Your user turned a knob in the plugin's window. The parameter has the value.
    Edit {
        /// The parameter.
        id: ParamId,
        /// What happened to the knob.
        kind: EditKind,
    },
    /// A node is silent: another node has the plugin, which plays in one place at a time. It is
    /// said once for each such node, when it is first rendered beside the other.
    NodeSilenced {
        /// The key of the silent node in its graph, or `None` for one rendered outside a graph.
        key: Option<NodeKey>,
    },
    /// The plugin's values were read into its parameters again, as after a preset. It comes once
    /// for each time the plugin said that its values changed, or was restarted.
    ValuesRead {
        /// Those that kept the value you set, which is on its way to the plugin.
        newer_writes: NewerWrites,
    },
    /// The plugin was restarted, and goes on in the node it has.
    Restarted,
    /// The plugin came back with another latency or other ports. The node it had is silent: make a
    /// new one with [`HostedPlugin::node`](crate::HostedPlugin::node).
    /// [`HostedPlugin::node_version`](crate::HostedPlugin::node_version) differs from the node's
    /// from then on.
    NeedsNewNode {
        /// The latency now.
        latency: Latency,
        /// Whether the ports changed, so the wires may have to too.
        has_new_ports: bool,
    },
    /// The plugin asks to be closed and loaded again: see
    /// [`HostedPlugin::reload`](crate::HostedPlugin::reload).
    NeedsReload,
    /// Something done for the plugin by itself failed, such as a restart. It is silent if it
    /// cannot go on.
    Failed(Error),
    /// The server of the plugin ended: it crashed, hung or was killed. The plugin is silent.
    Ended(Exit),
    /// Anything else the plugin says.
    Notice(Notice),
}

/// The most events kept for an app that does not read them.
pub(crate) const MAX_UNREAD_EVENTS: usize = 1024;

impl PluginEvent {
    /// Whether it asks you to do something, or says the plugin is over: never dropped for one
    /// that only informs.
    fn asks_for_something(&self) -> bool {
        matches!(
            self,
            Self::NeedsNewNode { .. }
                | Self::NodeSilenced { .. }
                | Self::NeedsReload
                | Self::Failed(_)
                | Self::Ended(_)
        )
    }
}

/// Adds `event` to those nobody has read, and returns whether one was lost.
///
/// An edit replaces the last one of its parameter if that is of the same kind: the cell has the
/// value. A full queue loses the oldest event that only informs.
pub(crate) fn push_bounded(events: &mut VecDeque<PluginEvent>, event: PluginEvent) -> bool {
    if let PluginEvent::Edit { id, kind } = &event {
        let last = events.iter_mut().rev().find_map(|queued| match queued {
            PluginEvent::Edit {
                id: of,
                kind: queued,
            } if of == id => Some(queued),
            _ => None,
        });
        if let Some(last) = last
            && std::mem::discriminant(last) == std::mem::discriminant(kind)
        {
            *last = *kind;
            return false;
        }
    }
    let is_full = events.len() >= MAX_UNREAD_EVENTS;
    if is_full {
        match events
            .iter()
            .position(|queued| !queued.asks_for_something())
        {
            Some(at) => drop(events.remove(at)),
            None if !event.asks_for_something() => return true,
            None => drop(events.pop_front()),
        }
    }
    events.push_back(event);
    is_full
}

#[derive(Debug)]
struct QueuedEvents {
    events: VecDeque<PluginEvent>,
    waker: Option<Waker>,
    /// Nothing more comes.
    is_closed: bool,
    /// Nobody will read what comes.
    is_receiver_dropped: bool,
    lost_events: SharedCounterWriter<Losses>,
}

#[derive(Debug)]
pub(crate) struct EventQueue {
    queued: Mutex<QueuedEvents>,
    event_arrived: Condvar,
}

impl EventQueue {
    pub(crate) fn new(lost: SharedCounterWriter<Losses>) -> (Arc<Self>, PluginEvents) {
        let queue = Arc::new(Self {
            queued: Mutex::new(QueuedEvents {
                events: VecDeque::new(),
                waker: None,
                is_closed: false,
                is_receiver_dropped: false,
                lost_events: lost,
            }),
            event_arrived: Condvar::new(),
        });
        let events = PluginEvents {
            queue: Arc::clone(&queue),
        };
        (queue, events)
    }

    pub(crate) fn push(&self, event: PluginEvent) {
        let waker = {
            let mut items = self.queued.lock();
            if items.is_receiver_dropped || items.is_closed {
                return;
            }
            if push_bounded(&mut items.events, event) {
                items.lost_events.add(Losses::lost(1));
            }
            items.waker.take()
        };
        self.event_arrived.notify_all();
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    pub(crate) fn close(&self) {
        let waker = {
            let mut items = self.queued.lock();
            items.is_closed = true;
            items.waker.take()
        };
        self.event_arrived.notify_all();
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

/// The events of a plugin in a server, as they happen.
///
/// A stream: await it, or wait with [`wait_next`](Self::wait_next) or a `for` loop. It ends when
/// the plugin closes: when its last handle and its last node are gone. The last 1024 you have not
/// read are kept, and older ones are counted in
/// [`PluginLosses::events`](crate::PluginLosses::events). Drop it if you want none: nothing then
/// piles up.
///
/// # Examples
///
/// ```no_run
/// use tutti_nodes_plugin::{PluginEvent, PluginEvents};
///
/// fn follow(events: PluginEvents) {
///     for event in events {
///         match event {
///             PluginEvent::NeedsNewNode { .. } => { /* make one */ }
///             PluginEvent::Ended(exit) => println!("the plugin's server ended: {exit:?}"),
///             _ => {}
///         }
///     }
/// }
/// ```
pub struct PluginEvents {
    queue: Arc<EventQueue>,
}

impl PluginEvents {
    /// Returns the next event, if one has happened. It never waits.
    pub fn try_next(&mut self) -> Option<PluginEvent> {
        self.queue.queued.lock().events.pop_front()
    }

    /// Waits for the next event, or returns `None` if no more will come.
    pub fn wait_next(&mut self) -> Option<PluginEvent> {
        let mut items = self.queue.queued.lock();
        loop {
            if let Some(event) = items.events.pop_front() {
                return Some(event);
            }
            if items.is_closed {
                return None;
            }
            items = self.queue.event_arrived.wait(items);
        }
    }

    /// Waits for the next event for `timeout` at most.
    ///
    /// # Errors
    ///
    /// [`Timeout`](WaitTimeoutError::Timeout) if none came, and
    /// [`Failed`](WaitTimeoutError::Failed) with [`ErrorKind::Gone`] if none will.
    pub fn wait_next_timeout(
        &mut self,
        timeout: Duration,
    ) -> Result<PluginEvent, WaitTimeoutError> {
        let deadline = Instant::now().checked_add(timeout);
        let mut items = self.queue.queued.lock();
        loop {
            if let Some(event) = items.events.pop_front() {
                return Ok(event);
            }
            if items.is_closed {
                return Err(WaitTimeoutError::Failed(Error::new(
                    ErrorKind::Gone,
                    "events: the plugin is closed",
                )));
            }
            let left = match deadline {
                Some(deadline) => deadline.saturating_duration_since(Instant::now()),
                None => Duration::MAX,
            };
            if left.is_zero() {
                return Err(WaitTimeoutError::Timeout);
            }
            items = self.queue.event_arrived.wait_timeout(items, left).0;
        }
    }
}

impl Stream for PluginEvents {
    type Item = PluginEvent;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<PluginEvent>> {
        let mut items = self.queue.queued.lock();
        if let Some(event) = items.events.pop_front() {
            return Poll::Ready(Some(event));
        }
        if items.is_closed {
            return Poll::Ready(None);
        }
        items.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

/// Waits for each event, until no more will come.
impl IntoIterator for PluginEvents {
    type Item = PluginEvent;
    type IntoIter = PluginEventsIter;

    fn into_iter(self) -> PluginEventsIter {
        PluginEventsIter { events: self }
    }
}

/// The [`PluginEvents`] of a plugin as an iterator, which waits for each.
#[derive(Debug)]
pub struct PluginEventsIter {
    events: PluginEvents,
}

impl Iterator for PluginEventsIter {
    type Item = PluginEvent;

    fn next(&mut self) -> Option<PluginEvent> {
        self.events.wait_next()
    }
}

impl Drop for PluginEvents {
    fn drop(&mut self) {
        let mut items = self.queue.queued.lock();
        items.is_receiver_dropped = true;
        items.events.clear();
    }
}

impl fmt::Debug for PluginEvents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginEvents").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use tutti_units::Normalized;

    use super::*;
    use crate::losses::PluginLosses;

    #[test]
    fn events_nobody_reads_do_not_pile_up() {
        let (counters, losses) = PluginLosses::new();
        let (queue, mut events) = EventQueue::new(counters.events);
        for _ in 0..MAX_UNREAD_EVENTS + 10 {
            queue.push(PluginEvent::Restarted);
        }
        assert_eq!(losses.events.get(), Losses::lost(10));
        let kept = std::iter::from_fn(|| events.try_next()).count();
        assert_eq!(kept, MAX_UNREAD_EVENTS);
        queue.push(PluginEvent::Restarted);
        drop(events);
        queue.push(PluginEvent::Restarted);
        assert!(queue.queued.lock().events.is_empty());
        assert_eq!(losses.events.get(), Losses::lost(10));
    }

    #[test]
    fn edits_of_one_parameter_merge_and_no_request_is_lost_to_them() {
        let (counters, losses) = PluginLosses::new();
        let (queue, mut events) = EventQueue::new(counters.events);
        let edit = |id, value| PluginEvent::Edit {
            id: ParamId::new(id),
            kind: EditKind::Value(Normalized::clamped(value)),
        };
        queue.push(PluginEvent::NeedsReload);
        queue.push(edit(0, 0.25));
        queue.push(edit(1, 0.25));
        queue.push(edit(0, 0.5));
        assert!(matches!(events.try_next(), Some(PluginEvent::NeedsReload)));
        assert!(matches!(
            events.try_next(),
            Some(PluginEvent::Edit { kind: EditKind::Value(value), .. }) if value.get() == 0.5
        ));
        assert!(events.try_next().is_some());
        assert!(events.try_next().is_none());

        // A full queue loses what informs, the oldest first.
        queue.push(PluginEvent::NeedsReload);
        for id in 0..MAX_UNREAD_EVENTS as u32 + 10 {
            queue.push(edit(id, 0.5));
        }
        assert!(matches!(events.try_next(), Some(PluginEvent::NeedsReload)));
        assert_eq!(losses.events.get().total(), 11);
    }

    #[test]
    fn the_stream_wakes_for_an_event_and_ends_with_the_plugin() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::task::Wake;

        #[derive(Default)]
        struct CountingWaker(AtomicUsize);
        impl Wake for CountingWaker {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        let (counters, _losses) = PluginLosses::new();
        let (queue, mut events) = EventQueue::new(counters.events);
        let wakes = Arc::new(CountingWaker::default());
        let waker = Arc::clone(&wakes).into();
        let mut cx = Context::from_waker(&waker);
        let mut poll = |events: &mut PluginEvents| Pin::new(events).poll_next(&mut cx);

        assert!(poll(&mut events).is_pending());
        queue.push(PluginEvent::Restarted);
        assert_eq!(wakes.0.load(Ordering::Relaxed), 1);
        assert!(matches!(
            poll(&mut events),
            Poll::Ready(Some(PluginEvent::Restarted))
        ));
        assert!(poll(&mut events).is_pending());
        queue.push(PluginEvent::NeedsReload);
        queue.close();
        assert_eq!(wakes.0.load(Ordering::Relaxed), 2);
        // What came before the end is still there.
        let mut left = events.into_iter();
        assert!(matches!(left.next(), Some(PluginEvent::NeedsReload)));
        assert!(left.next().is_none());
    }
}
