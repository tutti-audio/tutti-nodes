//! The background work to notify when something your program sets has changed.

use std::sync::Arc;

use tutti_graph_node::tutti_rt_notify::Notifier;
use tutti_rt_lock::Mutex;

/// The notifiers of the works that follow one value. Clones share the list. No audio thread
/// takes its lock.
#[derive(Clone, Debug, Default)]
pub(crate) struct NotifierList(Arc<Mutex<Vec<Notifier>>>);

impl NotifierList {
    /// Keeps `notifier` until it is closed, as that of a node without work soon is.
    pub(crate) fn add(&self, notifier: Notifier) {
        let mut notifiers = self.0.lock();
        notifiers.retain(|notifier| !notifier.is_closed());
        if !notifier.is_closed() {
            notifiers.push(notifier);
        }
    }

    pub(crate) fn notify(&self) {
        let mut notifiers = self.0.lock();
        notifiers.retain(|notifier| !notifier.is_closed());
        notifiers.iter().for_each(Notifier::notify);
    }
}
