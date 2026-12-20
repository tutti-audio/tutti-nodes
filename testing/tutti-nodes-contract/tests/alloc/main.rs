//! The allocation check runs a node inside `assert_no_alloc`, which aborts on an allocation: this
//! binary installs the allocator, so a node that passes here allocated nothing in `process`.

use assert_no_alloc::AllocDisabler;
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_contract::{Instance, Shape, process_does_not_allocate};

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

const SHAPE: Shape = Shape {
    signals: 1,
    controls: 1,
};

/// `y = x` through the signal input, with a mono control input it ignores.
struct Copy;

struct CopyProcessor {
    signal: AudioInput,
    out: AudioOutput,
}

impl<F: Float> Node<F> for Copy {
    fn prepare(
        &mut self,
        _config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let declaration = Declaration::builder()
            .audio_input(ChannelMap::MONO)
            .audio_input(ChannelMap::MONO)
            .audio_output(ChannelMap::MONO)
            .build()?;
        let [signal, _control] = declaration.audio_inputs().indices()?;
        let [out] = declaration.audio_outputs().indices()?;
        Ok((declaration, Box::new(CopyProcessor { signal, out })))
    }
}

impl<F: Float> Processor<F> for CopyProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let mut block = io.audio_block(self.signal, self.out);
        let (input, mut output) = block.split();
        output.plane_mut(0).copy_from_slice(input.plane(0));
    }
}

#[test]
fn a_node_that_allocates_nothing_in_process_passes_at_f32_and_f64() {
    process_does_not_allocate(
        || Instance::<f32>::new(Copy),
        SHAPE,
        RenderConfig::default(),
    );
    process_does_not_allocate(
        || Instance::<f64>::new(Copy),
        SHAPE,
        RenderConfig::default(),
    );
}
