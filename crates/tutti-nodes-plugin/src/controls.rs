//! What the app keeps of a node in the graph.

use std::fmt;

use arc_lend::Publisher;
use tutti_plugin::Notice;
use tutti_rt_metrics::SharedCounter;
use tutti_rt_slot::SlotSender;
use tutti_units::{Losses, Tail};

/// What you keep of a [`PluginNode`](crate::PluginNode) while it is in the graph.
pub struct PluginControls<P> {
    processor: SlotSender<P>,
    /// Published for each notice, with the plugin's tail.
    notices: Publisher<Tail>,
    tail: Tail,
    readings: PluginReadings,
}

/// Counts of what was lost since the node was made. A clone reads the same counts.
///
/// The details are in the processor's own counts, once you have it [back](PluginControls::take_back).
#[derive(Clone, Debug)]
pub struct PluginReadings {
    /// Blocks that were silent because the plugin failed them or, in a server, was late.
    pub blocks_lost: SharedCounter<Losses>,
    /// Events and parameter changes the plugin did not get.
    pub input_lost: SharedCounter<Losses>,
    /// Events the plugin sent that the graph did not get.
    pub output_lost: SharedCounter<Losses>,
    /// MIDI messages that plugins have no event for, such as clock messages, and those of a group the node does not
    /// take.
    pub unsupported: SharedCounter<Losses>,
    /// The transport changes published after the node rendered their frame (`lost`), and the
    /// publications at another rate than the graph's, which the node did not follow
    /// (`refused`): [`SyncedTransport`](tutti_nodes_control::SyncedTransport).
    pub transport_losses: SharedCounter<Losses>,
}

impl PluginReadings {
    pub(crate) fn new() -> Self {
        Self {
            blocks_lost: SharedCounter::new(),
            input_lost: SharedCounter::new(),
            output_lost: SharedCounter::new(),
            unsupported: SharedCounter::new(),
            transport_losses: SharedCounter::new(),
        }
    }
}

impl<P> PluginControls<P> {
    pub(crate) fn new(
        processor: SlotSender<P>,
        notices: Publisher<Tail>,
        tail: Tail,
        readings: PluginReadings,
    ) -> Self {
        Self {
            processor,
            notices,
            tail,
            readings,
        }
    }

    /// Tells the node about a notice of the plugin. Call it with every one of `Controller::take_notices`.
    ///
    /// The node takes a new [tail](Notice::TailChanged) from it, and calls the plugin again if it was resting, which is
    /// what [`ProcessRequested`](Notice::ProcessRequested) and [`FlushRequested`](Notice::FlushRequested) ask for.
    /// Everything else a notice asks of you stays yours.
    pub fn notice(&mut self, notice: &Notice) {
        if let Notice::TailChanged(tail) = notice {
            self.tail = *tail;
        }
        self.notices.publish(self.tail);
    }

    /// Returns the counts of what was lost.
    #[must_use]
    pub fn readings(&self) -> &PluginReadings {
        &self.readings
    }

    /// Returns the plugin's processor once the node is gone, to deactivate the plugin with.
    ///
    /// `None` while the node still has it. Remove the node, commit, and let the audio thread take the change; the
    /// graph drops the node when it reclaims it.
    pub fn take_back(&mut self) -> Option<P> {
        self.processor
            .take_back()
            .map(tutti_rt_slot::Returned::into_inner)
    }
}

impl<P> fmt::Debug for PluginControls<P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginControls")
            .field("tail", &self.tail)
            .field("readings", &self.readings)
            .finish_non_exhaustive()
    }
}
