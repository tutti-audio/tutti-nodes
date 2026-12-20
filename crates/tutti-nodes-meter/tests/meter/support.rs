//! What the tests of the meters share: a rig that plays a signal into a meter block by block, and
//! the signals of the standards.

use std::f64::consts::TAU;
use tutti_buffers::Float;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, AudioInput, Node, OutputFrame, RenderConfig};
use tutti_units::{Frame, Samples};

/// The sample rate of the default configuration.
pub(crate) const RATE: f64 = 48_000.0;

/// A meter prepared on a rig, played a block at a time.
pub(crate) struct Played<F: Float> {
    rig: NodeRig<F>,
    ports: Vec<AudioInput>,
    frame: u64,
    alignment: usize,
    arrival: usize,
}

impl<F: Float> Played<F> {
    /// The rig over `node` at the default configuration.
    pub(crate) fn new(node: &mut impl Node<F>) -> Self {
        let rig = NodeRig::<F>::prepare(node, RenderConfig::default()).unwrap();
        let ports = rig
            .declaration()
            .audio_inputs()
            .iter()
            .map(|(p, _)| p)
            .collect();
        Self {
            rig,
            ports,
            frame: 0,
            alignment: 0,
            arrival: 0,
        }
    }

    /// The same rig where the graph's outputs are `alignment` frames ahead of the block and the
    /// node's input arrives `arrival` frames behind them.
    pub(crate) fn aligned(mut self, alignment: usize, arrival: usize) -> Self {
        self.alignment = alignment;
        self.arrival = arrival;
        self
    }

    /// The frame of the script the next block starts at.
    pub(crate) fn frame(&self) -> u64 {
        self.frame
    }

    /// Plays one block of `frames` frames: input port 0 reads `signal(channel, frame)` and control
    /// input `n` reads the constant `controls[n]`, an input of zeros marked silent as the renderer
    /// marks an unwired one.
    pub(crate) fn block(
        &mut self,
        frames: usize,
        signal: &impl Fn(usize, u64) -> f64,
        controls: &[f64],
    ) {
        for (position, &port) in self.ports.iter().enumerate() {
            let mut planes = self.rig.audio_input_mut(port);
            let mut zeros = true;
            for channel in 0..planes.channels().count() {
                for (at, sample) in planes
                    .plane_mut(channel)
                    .iter_mut()
                    .take(frames)
                    .enumerate()
                {
                    let value = if position == 0 {
                        signal(channel, self.frame + at as u64)
                    } else {
                        controls.get(position - 1).copied().unwrap_or(0.0)
                    };
                    zeros &= value == 0.0;
                    *sample = F::from_design(value);
                }
            }
            if zeros {
                self.rig.silence_audio_input(port);
            }
        }
        let output = OutputFrame::new(
            Frame::new(self.frame),
            Alignment::new(Samples::new(self.alignment)),
            Arrival::new(Samples::new(self.arrival)),
        );
        self.rig.run(Samples::new(frames), output).unwrap();
        self.frame += frames as u64;
    }

    /// Plays `total` frames in blocks of `block` (the last shorter), calling `after` with the frame
    /// each block ends at.
    pub(crate) fn play(
        &mut self,
        total: u64,
        block: usize,
        signal: &impl Fn(usize, u64) -> f64,
        controls: &[f64],
        mut after: impl FnMut(u64),
    ) {
        let end = self.frame + total;
        while self.frame < end {
            let frames = block.min((end - self.frame) as usize);
            self.block(frames, signal, controls);
            after(self.frame);
        }
    }
}

/// Every channel the same sine of `cycles` per frame at `level` dBFS, from frame 0.
pub(crate) fn sine(hz: f64, level: f64) -> impl Fn(usize, u64) -> f64 {
    let amplitude = 10f64.powf(level / 20.0);
    move |_, frame| amplitude * (TAU * hz / RATE * frame as f64).sin()
}

/// A sine of `hz` at `level` dBFS in the channels of `which` only.
pub(crate) fn sine_in(which: &'static [usize], hz: f64, level: f64) -> impl Fn(usize, u64) -> f64 {
    let wave = sine(hz, level);
    move |channel, frame| {
        if which.contains(&channel) {
            wave(channel, frame)
        } else {
            0.0
        }
    }
}

/// The frames of `seconds`.
pub(crate) fn frames(seconds: f64) -> u64 {
    (seconds * RATE) as u64
}
