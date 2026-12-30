//! `write_while_skipped_gives` refuses a figure the node does not give, and a node it cannot state
//! one for.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use tutti_buffers::ChannelMap;
use tutti_graph_contract::{Gap, Shape, Source};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, FixedRate, Io, Node, PrepareContext, PrepareError,
    Processor, RenderConfig,
};
use tutti_nodes_contract::write_while_skipped_gives;
use tutti_units::{Frame, Samples};

/// Its input times the gain of a cell. It rests on a silent input and wakes for a write.
struct Scaled {
    gain: Arc<AtomicU32>,
    has_event_output: bool,
}

struct ScaledProcessor {
    gain: Arc<AtomicU32>,
    read: u32,
    input: AudioInput,
    out: AudioOutput,
}

impl Node<f32> for Scaled {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let input = ports.audio_input(ChannelMap::MONO);
        let out = ports.audio_output(ChannelMap::MONO);
        if self.has_event_output {
            ports.event_output(FixedRate::ZERO);
        }
        let processor = ScaledProcessor {
            gain: Arc::clone(&self.gain),
            read: self.gain.load(Ordering::Relaxed),
            input,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

impl Processor<f32> for ScaledProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        self.read = self.gain.load(Ordering::Relaxed);
        let gain = f32::from_bits(self.read);
        let silent = io.audio_input_is_silent(self.input);
        let mut block = io.audio_block(self.input, self.out);
        let (input, mut output) = block.split();
        for (y, x) in output.plane_mut(0).iter_mut().zip(input.plane(0)) {
            *y = gain * x;
        }
        if silent {
            io.report_idle();
        }
    }

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        self.gain.load(Ordering::Relaxed) != self.read
    }
}

/// Writes a gain of 2 over one of 1, and holds what comes back to `figure` for an input of 0.5.
fn written(has_event_output: bool, figure: f64) {
    write_while_skipped_gives(
        move || {
            let gain = Arc::new(AtomicU32::new(1.0_f32.to_bits()));
            let node = Scaled {
                gain: Arc::clone(&gain),
                has_event_output,
            };
            let write = move || gain.store(2.0_f32.to_bits(), Ordering::Relaxed);
            (node, write)
        },
        Shape::new(1, 0),
        RenderConfig::default(),
        Gap::new(200).with_signal(Source::Constant(0.5)),
        |_, _, _| figure,
        0.0,
    );
}

#[test]
fn a_write_that_gives_the_stated_figure_passes() {
    written(false, 1.0);
}

#[test]
#[should_panic(expected = "the figure is")]
fn a_write_that_does_not_give_the_stated_figure_is_caught() {
    written(false, 0.25);
}

#[test]
#[should_panic(expected = "the figure states audio only")]
fn a_figure_of_samples_is_refused_for_a_node_with_an_event_output() {
    written(true, 1.0);
}
