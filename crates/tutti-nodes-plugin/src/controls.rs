//! What the app keeps of a node in the graph.

use std::fmt;

use arc_lend::Publisher;
use tutti_plugin::Notice;
use tutti_rt_metrics::{SharedCounter, SharedCounterWriter, shared_counter};
use tutti_rt_slot::SlotSender;
use tutti_units::{Losses, Tail};

/// What you keep of a [`PluginNode`](crate::PluginNode) while it is in the graph.
///
/// Use it to pass the plugin's notices to the node, to read what was lost, and to get the plugin's
/// processor back when the node is gone.
///
/// # Examples
///
/// Now and then on the main thread, pass on the notices. After the node is removed, take the plugin
/// back:
///
/// ```no_run
/// use tutti_nodes_plugin::PluginControls;
/// use tutti_nodes_plugin::tutti_plugin::in_process::{Controller, Processor};
///
/// fn idle(controller: &mut Controller, controls: &mut PluginControls<Processor<f32>>) {
///     for notice in controller.take_notices() {
///         controls.notice(&notice);
///     }
/// }
///
/// // After `graph.remove(key)`, `graph.commit()`, a rendered block and `graph.reclaim()`.
/// fn close(
///     controller: Controller,
///     mut controls: PluginControls<Processor<f32>>,
/// ) -> Result<(), Box<dyn std::error::Error>> {
///     if let Some(processor) = controls.take_back() {
///         controller.deactivate(processor)?;
///     }
///     Ok(())
/// }
/// ```
pub struct PluginControls<P> {
    processor: SlotSender<P>,
    /// Published for each notice, with the plugin's tail.
    notices: Publisher<Tail>,
    tail: Tail,
    /// The counts of what was lost.
    pub readings: PluginReadings,
}

/// Counts of what was lost since the node was made.
///
/// A clone reads the same counts. The details are in the processor's own counts, once you have it
/// [back](PluginControls::take_back).
#[derive(Clone, Debug)]
pub struct PluginReadings {
    /// Blocks that were silent because the plugin failed them or, in a server, was late.
    pub blocks_lost: SharedCounter<Losses>,
    /// Events and parameter changes the plugin did not get.
    pub input_lost: SharedCounter<Losses>,
    /// Events the plugin sent that the graph did not get.
    pub output_lost: SharedCounter<Losses>,
    /// MIDI messages that plugins have no event for, such as clock messages, and those of a group
    /// the node does not take.
    pub unsupported: SharedCounter<Losses>,
    /// The transport changes published after the node rendered their frame (`lost`), and the
    /// publications at another rate than the graph's, which the node did not follow
    /// (`refused`): [`SyncedTransport`](tutti_nodes_control::SyncedTransport).
    pub transport_losses: SharedCounter<Losses>,
}

/// What the node and its processors add to: the writers behind a [`PluginReadings`].
#[derive(Clone, Debug)]
pub(crate) struct PluginCounters {
    pub(crate) blocks_lost: SharedCounterWriter<Losses>,
    pub(crate) input_lost: SharedCounterWriter<Losses>,
    pub(crate) output_lost: SharedCounterWriter<Losses>,
    pub(crate) unsupported: SharedCounterWriter<Losses>,
    pub(crate) transport_losses: SharedCounterWriter<Losses>,
}

impl PluginReadings {
    /// The counts of a new node, and the writers it counts with.
    pub(crate) fn new() -> (PluginCounters, Self) {
        let (blocks_lost_writer, blocks_lost) = shared_counter();
        let (input_lost_writer, input_lost) = shared_counter();
        let (output_lost_writer, output_lost) = shared_counter();
        let (unsupported_writer, unsupported) = shared_counter();
        let (transport_losses_writer, transport_losses) = shared_counter();
        let counters = PluginCounters {
            blocks_lost: blocks_lost_writer,
            input_lost: input_lost_writer,
            output_lost: output_lost_writer,
            unsupported: unsupported_writer,
            transport_losses: transport_losses_writer,
        };
        let readings = Self {
            blocks_lost,
            input_lost,
            output_lost,
            unsupported,
            transport_losses,
        };
        (counters, readings)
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

    /// Tells the node about a notice of the plugin.
    ///
    /// Call it with every one that `Controller::take_notices` returns. The node takes a new
    /// [tail](Notice::TailChanged) from it (how long the plugin keeps sounding after its input
    /// stops). It also calls a resting plugin again, which is what
    /// [`ProcessRequested`](Notice::ProcessRequested) and
    /// [`FlushRequested`](Notice::FlushRequested) ask for. Everything else a notice asks of you
    /// stays yours.
    ///
    /// # Examples
    ///
    /// See the [type's example](PluginControls#examples).
    pub fn notice(&mut self, notice: &Notice) {
        if let Notice::TailChanged(tail) = notice {
            self.tail = *tail;
        }
        self.notices.publish(self.tail);
    }

    /// Returns the plugin's processor once the node is gone, to deactivate the plugin with.
    ///
    /// Returns `None` while the node still has it. Remove the node, commit, and let the audio
    /// thread take the change. The graph drops the node when it reclaims it.
    ///
    /// # Examples
    ///
    /// See the [type's example](PluginControls#examples).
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
