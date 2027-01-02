//! The input of an effect, as late as the plugin is: what plays where there is no plugin.

use tutti_buffers::{Float, PlanesMut};
use tutti_dsp_delay_line::DelayLine;
use tutti_graph_node::{AudioInput, Io};
use tutti_units::Samples;

#[derive(Debug)]
pub(crate) struct DrySignal<F: Float> {
    latency: usize,
    /// For each output port, a line for each of its channels that the input port of the same
    /// place has.
    delay_lines: Box<[Box<[DelayLine<F>]>]>,
    /// The frames of the last block fed.
    fed_frames: usize,
}

impl<F: Float> DrySignal<F> {
    /// `channels` of each output port are those the input port of the same place has too.
    pub(crate) fn new(channels: &[usize], latency: Samples, max_block: usize) -> Self {
        let capacity = Samples::new(latency.get() + max_block);
        let delay_lines = channels
            .iter()
            .map(|&channels| (0..channels).map(|_| DelayLine::new(capacity)).collect());
        Self {
            latency: latency.get(),
            delay_lines: delay_lines.collect(),
            fed_frames: 0,
        }
    }

    /// Whether there is an input to hear: the plugin is an effect.
    pub(crate) fn is_effect(&self) -> bool {
        self.delay_lines.iter().any(|lines| !lines.is_empty())
    }

    /// Takes in the block at the inputs. Call it once in each block.
    pub(crate) fn feed(&mut self, inputs: &[AudioInput], io: &Io<'_, '_, F>) {
        self.fed_frames = io.block_frames().get();
        for (&port, delay_lines) in inputs.iter().zip(&mut self.delay_lines) {
            let planes = io.audio_input(port);
            for (channel, line) in delay_lines.iter_mut().enumerate() {
                for &x in planes.plane(channel) {
                    line.push(x);
                }
            }
        }
    }

    /// Writes the frames of the block fed from `start` on to `outputs`, late by the latency. An
    /// output with no input is silent.
    pub(crate) fn write_delayed(&self, outputs: &mut [PlanesMut<'_, F>], start: usize) {
        for (port, out) in outputs.iter_mut().enumerate() {
            out.silence();
            let Some(delay_lines) = self.delay_lines.get(port) else {
                continue;
            };
            for (channel, line) in delay_lines.iter().enumerate() {
                for (frame, x) in out.plane_mut(channel).iter_mut().enumerate() {
                    let back = self.fed_frames - 1 - (start + frame) + self.latency;
                    *x = line.read_whole(Samples::new(back));
                }
            }
        }
    }
}
