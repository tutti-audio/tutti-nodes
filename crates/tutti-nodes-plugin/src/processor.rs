//! A plugin's processor, in the graph's samples, or in `f32` for a plugin that takes no `f64`.

use std::fmt;

use arrayvec::ArrayVec;
use tutti_buffers::{Float, Planes, PlanesBuf, PlanesMut};
use tutti_events::Timed;
use tutti_graph_node::MAX_PORTS_PER_KIND;
use tutti_plugin::{Event, Output, ParamChange, ParamModulation, ProcessStatus, ProcessorCounts};
use tutti_plugin_types::{Layout, Setup};

use crate::hosted::{Block, BlockLost, Hosted};

/// The processor of an activated plugin: `P` takes the graph's samples, and `Q` takes `f32`.
pub enum PluginProcessor<P, Q> {
    InGraphSamples(P),
    Converted(Box<ConvertedProcessor<Q>>),
}

/// An `f32` processor, and the blocks its audio is converted in.
pub struct ConvertedProcessor<Q> {
    pub(crate) processor: Q,
    pub(crate) conversion_buffers: ConversionBuffers,
}

/// One block of each audio port that is on.
pub(crate) struct ConversionBuffers {
    inputs: Vec<PlanesBuf<f32>>,
    outputs: Vec<PlanesBuf<f32>>,
}

impl<P, Q> fmt::Debug for PluginProcessor<P, Q> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let converted = matches!(self, Self::Converted(_));
        f.debug_struct("PluginProcessor")
            .field("converted", &converted)
            .finish_non_exhaustive()
    }
}

impl<Q> fmt::Debug for ConvertedProcessor<Q> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Converted").finish_non_exhaustive()
    }
}

impl ConversionBuffers {
    pub(crate) fn new(setup: &Setup, layout: &Layout) -> Self {
        let frames = tutti_units::Samples::new(setup.max_block.get());
        let buffers = |ports: &[Option<tutti_buffers::ChannelMap>]| {
            let ports = ports.iter().flatten();
            ports
                .map(|map| PlanesBuf::zero(map.channels(), frames))
                .collect()
        };
        Self {
            inputs: buffers(layout.inputs()),
            outputs: buffers(layout.outputs()),
        }
    }
}

impl<F: Float, P: Hosted<F>, Q: Hosted<f32>> Hosted<F> for PluginProcessor<P, Q> {
    fn event(&mut self, event: Timed<Event<'_>>) -> bool {
        match self {
            Self::InGraphSamples(processor) => processor.event(event),
            Self::Converted(converted) => converted.processor.event(event),
        }
    }

    fn clear_sound(&mut self) {
        match self {
            Self::InGraphSamples(processor) => processor.clear_sound(),
            Self::Converted(converted) => converted.processor.clear_sound(),
        }
    }

    fn param(&mut self, change: Timed<ParamChange>) -> bool {
        match self {
            Self::InGraphSamples(processor) => processor.param(change),
            Self::Converted(converted) => converted.processor.param(change),
        }
    }

    fn modulation(&mut self, modulation: Timed<ParamModulation>) -> bool {
        match self {
            Self::InGraphSamples(processor) => processor.modulation(modulation),
            Self::Converted(converted) => converted.processor.modulation(modulation),
        }
    }

    fn set(&mut self, change: ParamChange) -> bool {
        match self {
            Self::InGraphSamples(processor) => processor.set(change),
            Self::Converted(converted) => converted.processor.set(change),
        }
    }

    fn has_pending(&mut self) -> bool {
        match self {
            Self::InGraphSamples(processor) => processor.has_pending(),
            Self::Converted(converted) => converted.processor.has_pending(),
        }
    }

    fn counts(&self) -> ProcessorCounts {
        match self {
            Self::InGraphSamples(processor) => processor.counts(),
            Self::Converted(converted) => converted.processor.counts(),
        }
    }

    fn run<'c>(
        &mut self,
        block: Block<'_>,
        inputs: &[Planes<'c, F>],
        outputs: &mut [PlanesMut<'c, F>],
        out: &mut Output,
    ) -> Result<ProcessStatus, BlockLost> {
        let converted = match self {
            Self::InGraphSamples(processor) => return processor.run(block, inputs, outputs, out),
            Self::Converted(converted) => converted,
        };
        let frames = block.frames.get();
        let buffers = &mut converted.conversion_buffers;
        for (buffer, input) in buffers.inputs.iter_mut().zip(inputs) {
            let mut planes = buffer.as_planes_mut();
            for (to, from) in planes.iter_mut().zip(input.iter()) {
                for (to, from) in to.iter_mut().zip(from) {
                    *to = from.to_f32();
                }
            }
        }
        let audio_in: ArrayVec<Planes<'_, f32>, MAX_PORTS_PER_KIND> = buffers
            .inputs
            .iter()
            .map(|buffer| buffer.as_planes().slice(..frames))
            .collect();
        let mut whole: ArrayVec<PlanesMut<'_, f32>, MAX_PORTS_PER_KIND> = buffers
            .outputs
            .iter_mut()
            .map(PlanesBuf::as_planes_mut)
            .collect();
        let mut audio_out: ArrayVec<PlanesMut<'_, f32>, MAX_PORTS_PER_KIND> = whole
            .iter_mut()
            .map(|planes| planes.slice_mut(..frames))
            .collect();
        let status = converted
            .processor
            .run(block, &audio_in, &mut audio_out, out)?;
        for (from, output) in audio_out.iter().zip(outputs) {
            for (to, from) in output.iter_mut().zip(from.iter()) {
                for (to, from) in to.iter_mut().zip(from) {
                    *to = F::from_f32(*from);
                }
            }
        }
        Ok(status)
    }
}
