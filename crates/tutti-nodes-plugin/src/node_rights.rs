//! Which node of a plugin has the right to play it, and how many nodes there are.
//!
//! It is atomics alone, named through `super::atomic`, so that the loom model in `tests/` builds
//! this very file with loom's.

use super::atomic::{AtomicU64, Ordering};

/// Who plays a plugin. A node is its number, from 1 on, each greater than those before.
#[derive(Debug)]
pub(crate) struct NodeRights {
    /// The node that has the right, or 0 for none.
    right_holder: AtomicU64,
    /// The nodes that are prepared and not yet removed, of the newest ports and latency: the
    /// version of those in the upper half, their count in the lower.
    live_nodes: AtomicU64,
}

impl NodeRights {
    pub(crate) fn new() -> Self {
        Self {
            right_holder: AtomicU64::new(0),
            live_nodes: AtomicU64::new(0),
        }
    }

    /// Gives `node` the right, unless a newer one has it: a plan that has the node was taken.
    pub(crate) fn take_right(&self, node: u64) {
        self.right_holder.fetch_max(node, Ordering::AcqRel);
    }

    /// Whether `node` has the right. With no node that has it, `node` gets it.
    pub(crate) fn has_right(&self, node: u64) -> bool {
        match self
            .right_holder
            .compare_exchange(0, node, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => true,
            Err(owner) => owner == node,
        }
    }

    /// Gives up the right of `node`, and returns whether it had it.
    pub(crate) fn give_up_right(&self, node: u64) -> bool {
        self.right_holder
            .compare_exchange(node, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Takes the right from whoever has it.
    pub(crate) fn revoke_right(&self) {
        self.right_holder.store(0, Ordering::Release);
    }

    /// Counts a node made for the ports and latency of `version`.
    pub(crate) fn add_node(&self, version: u32) {
        self.change_live_count(|counted, count| match counted.cmp(&version) {
            std::cmp::Ordering::Less => Some((version, 1)),
            std::cmp::Ordering::Equal => Some((counted, count + 1)),
            // Made for a plugin that has since changed: it never plays.
            std::cmp::Ordering::Greater => None,
        });
    }

    /// Counts a node of `version` out. Returns whether it was the last one.
    pub(crate) fn remove_node(&self, version: u32) -> bool {
        self.change_live_count(|counted, count| {
            (counted == version && count > 0).then(|| (counted, count - 1))
        }) == Some(0)
    }

    /// Whether a node made for the ports and latency of `version` is there.
    pub(crate) fn has_node(&self, version: u32) -> bool {
        let (counted, count) = version_and_count(self.live_nodes.load(Ordering::Acquire));
        counted == version && count > 0
    }

    /// Whether a node of any version is there.
    // The loom model builds this file and does not ask it.
    #[allow(dead_code)]
    pub(crate) fn has_any_node(&self) -> bool {
        version_and_count(self.live_nodes.load(Ordering::Acquire)).1 > 0
    }

    /// Changes the version and count as `change` says, and returns the new count.
    fn change_live_count(&self, change: impl Fn(u32, u32) -> Option<(u32, u32)>) -> Option<u32> {
        let mut now = self.live_nodes.load(Ordering::Acquire);
        loop {
            let (version, count) = version_and_count(now);
            let (version, count) = change(version, count)?;
            let next = u64::from(version) << 32 | u64::from(count);
            match self.live_nodes.compare_exchange_weak(
                now,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Some(count),
                Err(other) => now = other,
            }
        }
    }
}

/// The version and the count in one word.
fn version_and_count(word: u64) -> (u32, u32) {
    ((word >> 32) as u32, word as u32)
}
