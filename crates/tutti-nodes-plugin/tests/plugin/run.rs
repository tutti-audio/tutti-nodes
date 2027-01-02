//! A node run in blocks of any length, in either sample type.

use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
use tutti_ump::Ump;
use tutti_units::{Frame, Samples};

use crate::app::PluginNodeOf;

pub(crate) struct NodeRun<F: Float> {
    pub(crate) rig: NodeRig<F>,
    pub(crate) frame: u64,
    /// What every audio input but the control input has.
    pub(crate) input: F,
    /// The signal at the last audio input by frame, if that is a control input.
    pub(crate) control: Option<fn(u64) -> f32>,
}

impl<F: Float> NodeRun<F> {
    pub(crate) fn new(node: &mut PluginNodeOf<F>) -> Self {
        Self::with_config(node, RenderConfig::default())
    }

    pub(crate) fn with_config(node: &mut PluginNodeOf<F>, config: RenderConfig) -> Self {
        let mut rig = NodeRig::prepare(node, config).expect("the node prepares");
        rig.honour_idle(true);
        Self {
            rig,
            frame: 0,
            input: F::ZERO,
            control: None,
        }
    }

    fn set_inputs(&mut self, frames: usize, events: &[Timed<Ump>]) {
        let inputs = self.rig.declaration().audio_inputs();
        let ports: Vec<_> = inputs.iter().map(|(port, _)| port).collect();
        for (at, &port) in ports.iter().enumerate() {
            let control = self.control.filter(|_| at + 1 == ports.len());
            let mut planes = self.rig.audio_input_mut(port);
            if let Some(signal) = control {
                let first = self.frame;
                for (x, frame) in planes.plane_mut(0)[..frames].iter_mut().zip(first..) {
                    *x = F::from_design(f64::from(signal(frame)));
                }
            } else if self.input == F::ZERO {
                self.rig.silence_audio_input(port);
            } else {
                for channel in 0..planes.channels().count() {
                    planes.plane_mut(channel)[..frames].fill(self.input);
                }
            }
        }
        if let Ok([port]) = self.rig.declaration().event_inputs().indices::<1>() {
            let slots = self.rig.event_input_mut(port);
            slots.clear();
            let mut block = slots.events_mut(Samples::new(frames));
            for &event in events {
                block.push(event).expect("room for the event");
            }
        }
    }

    /// Runs a block of `frames` frames with these events, and returns the first channel of the
    /// main output and how many times the block allocated or freed.
    pub(crate) fn counted(&mut self, frames: usize, events: &[Timed<Ump>]) -> (Vec<F>, u64) {
        self.set_inputs(frames, events);
        let output = OutputFrame::new(
            Frame::new(self.frame),
            Alignment::new(Samples::ZERO),
            Arrival::new(Samples::ZERO),
        );
        let before = tutti_graph_contract::Counting::calls_on_this_thread();
        let ran = self.rig.run(Samples::new(frames), output);
        let calls = tutti_graph_contract::Counting::calls_on_this_thread() - before;
        ran.expect("the block runs");
        self.frame += frames as u64;
        assert_eq!(self.rig.panic_message(), None);
        let outputs = self.rig.declaration().audio_outputs();
        let port = outputs.iter().next().expect("an output").0;
        let heard = self.rig.audio_output(port).plane(0)[..frames].to_vec();
        (heard, calls)
    }

    pub(crate) fn play(&mut self, frames: usize, events: &[Timed<Ump>]) -> Vec<F> {
        self.counted(frames, events).0
    }
}
