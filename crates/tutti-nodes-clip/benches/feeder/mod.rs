//! The reading of streamed clips run by hand, between blocks: these benches render faster than
//! real time, which a graph's queue does not.

use std::sync::Arc;
use tutti_graph_node::{
    BackgroundWork, Declaration, Due, Node, PrepareContext, PrepareError, Processor, Readiness,
    WorkContext,
};
use tutti_nodes_clip::{Clip, ClipControls};
use tutti_rt_lock::Mutex;
use tutti_rt_notify::{Notifier, Notifiers};
use tutti_units::Frame;

type SharedWork = Arc<Mutex<Option<Box<dyn BackgroundWork>>>>;

/// A clip whose work goes to a [`ClipFeeder`] in place of the graph.
pub(crate) struct HandFedClip {
    clip: Clip,
    work: SharedWork,
}

impl Node<f32> for HandFedClip {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let prepared = self.clip.prepare(cx)?;
        *self.work.lock() = Node::<f32>::take_work(&mut self.clip);
        Ok(prepared)
    }

    fn readiness(&self) -> Option<Box<dyn Readiness>> {
        Node::<f32>::readiness(&self.clip)
    }
}

/// The reading of one clip.
pub(crate) struct ClipFeeder {
    work: SharedWork,
    pub(crate) controls: ClipControls,
    notifier: Notifier,
}

impl ClipFeeder {
    /// Reads until the clip's work has nothing to do at once. A loaded clip has none.
    pub(crate) fn fill(&mut self) {
        let mut work = self.work.lock();
        let Some(work) = work.as_mut() else {
            return;
        };
        let mut cx = WorkContext::new(Frame::ZERO, &self.notifier);
        loop {
            work.step(&mut cx).expect("a step");
            if !matches!(work.due(&mut cx), Due::Now { .. }) {
                return;
            }
        }
    }
}

/// Splits a new clip into the node and its reading.
pub(crate) fn split_for_hand_feeding(
    (clip, controls): (Clip, ClipControls),
) -> (HandFedClip, ClipFeeder) {
    let work = SharedWork::default();
    let (notifiers, _) = Notifiers::new();
    let feeder = ClipFeeder {
        work: Arc::clone(&work),
        controls,
        notifier: notifiers.notifier().0,
    };
    (HandFedClip { clip, work }, feeder)
}
