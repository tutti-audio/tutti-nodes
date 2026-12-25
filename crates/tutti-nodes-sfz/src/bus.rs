//! [`Buses`], the stereo pairs the voices add to: the node's outputs and its sends.

use core::ops::Range;

use arrayvec::ArrayVec;
use tutti_buffers::Float;
use tutti_dsp_sample::SamplePoint;
use tutti_sfz::{Bank, Inputs, Tuning, Voice, VoiceOutputs, World};

use crate::node::Outputs;

/// The effect buses an instrument sends to, `fx1` to `fx4`.
pub(crate) const SENDS: usize = 4;

/// The most stereo pairs a node writes.
pub(crate) const BUSES: usize = Outputs::MAX + SENDS;

/// The planes of the outputs, and after them those of the sends.
#[derive(Debug)]
pub(crate) struct Buses<F> {
    pub(crate) planes: Box<[[Vec<F>; 2]]>,
    outputs: usize,
}

impl<F: Float + SamplePoint<F>> Buses<F> {
    pub(crate) fn new(outputs: Outputs, frames: usize) -> Self {
        let outputs = outputs.get();
        let planes = (0..outputs + SENDS)
            .map(|_| core::array::from_fn(|_| vec![F::ZERO; frames]))
            .collect();
        Self { planes, outputs }
    }

    pub(crate) fn clear(&mut self, span: Range<usize>) {
        for plane in self.planes.iter_mut().flatten() {
            plane[span.clone()].fill(F::ZERO);
        }
    }

    /// Adds the next frames of `voice` over `span`.
    pub(crate) fn add(
        &mut self,
        voice: &mut Voice<F>,
        bank: &Bank,
        inputs: &Inputs<'_, impl World, F>,
        tuning: Tuning,
        span: Range<usize>,
    ) {
        let (main, sends) = self.planes.split_at_mut(self.outputs);
        let [a, b, c, d] = sends else {
            return;
        };
        let pair = |plane| span_of(plane, span.clone());
        let mut outputs: ArrayVec<_, { Outputs::MAX }> = main
            .iter_mut()
            .map(|plane| span_of(plane, span.clone()))
            .collect();
        voice.render(
            bank,
            inputs,
            tuning,
            VoiceOutputs {
                outputs: &mut outputs,
                sends: [pair(a), pair(b), pair(c), pair(d)],
            },
        );
    }
}

fn span_of<F>([left, right]: &mut [Vec<F>; 2], span: Range<usize>) -> [&mut [F]; 2] {
    [&mut left[span.clone()], &mut right[span]]
}
