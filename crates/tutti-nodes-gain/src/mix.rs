//! The mix node.

use crate::weigh::{GRID, accumulate, clear};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_interpolation::Ramp;
use tutti_graph_controls::{Control, ControlInputs, DesignedValues, Grid, Ports};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::{Controls, Param};
use tutti_units::{Gain, Latency, Samples, Tail};

/// The knobs of a [`Mix`] node, one for each signal, in the order of its inputs.
///
/// Clones are the same knobs, so any thread can have them.
#[derive(Clone, Debug, Controls)]
pub struct MixControls {
    /// The weight of each signal: the factor it is multiplied by.
    ///
    /// The node limits it to [`MIN`](Self::MIN) to [`MAX`](Self::MAX) when it reads it.
    pub weights: Vec<Param<Gain>>,
}

impl MixControls {
    /// The lowest weight, -16: the signal inverted and sixteen times as loud.
    pub const MIN: Gain = Gain::new(-16.0);

    /// The highest weight, 16.
    pub const MAX: Gain = Gain::new(16.0);
}

/// A small mixer: adds signals together, each at its own level.
///
/// The level of a signal is its *weight*, a plain factor and not decibels: 1 adds the signal as it
/// is, 0.5 at half size and 0 not at all. A negative weight turns the wave upside down. Weights go
/// from [`MixControls::MIN`] to [`MixControls::MAX`], and nothing scales the sum down, so many loud
/// signals can go over full scale.
///
/// A new weight is reached in a short glide. See [Changing a control](crate#changing-a-control).
///
/// # Ports
///
/// For `N` weights:
///
/// | Port | Carries |
/// |---|---|
/// | audio inputs 0 to `N - 1` | the signals, with the channels given to [`new`](Self::new) |
/// | audio inputs `N` to `2N - 1` | a control input for each weight, mono: what to add to it |
/// | audio output 0 | the sum, with the signals' channels |
///
/// With no weights the node has only its output, which is silent.
///
/// A graph's `connect_audio` always wires into input 0, so a second call adds to the first signal,
/// under the first weight. To give a signal a weight of its own, wire it to its input with
/// `connect`.
///
/// # Latency, tail and idle
///
/// The node has no latency and no tail. It rests once every input is silent and every glide is
/// over. Changing a weight wakes it.
///
/// # Examples
///
/// Add half of a second signal to a first one, here by running the node alone, without a graph:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_gain::Mix;
/// use tutti_units::Gain;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut mix, _weights) = Mix::<f32>::new(ChannelMap::MONO, &[Gain::UNITY, Gain::new(0.5)]);
///
/// let mut rig = NodeRig::prepare(&mut mix, RenderConfig::default())?;
/// let [first, second, _, _] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(first).plane_mut(0).fill(0.25);
/// rig.audio_input_mut(second).plane_mut(0).fill(0.5);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), start)?;
///
/// assert_eq!(rig.audio_output(out).plane(0), [0.25 + 0.5 * 0.5; 64]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Mix<F> {
    map: ChannelMap,
    weights: Vec<Param<Gain>>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Mix<F> {
    /// Creates a mixer with one input for each of `weights`, and the knobs that move them.
    ///
    /// Every signal has the channels of `map`.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_gain::Mix;
    /// use tutti_units::Gain;
    ///
    /// let (_node, controls) = Mix::<f32>::new(ChannelMap::STEREO, &[Gain::UNITY, Gain::UNITY]);
    /// controls.weights[1].store(Gain::new(0.25)); // the second signal, at a quarter
    /// assert_eq!(controls.weights.len(), 2);
    /// ```
    #[must_use]
    pub fn new(map: ChannelMap, weights: &[Gain]) -> (Self, MixControls) {
        let controls = MixControls {
            weights: weights.iter().map(|&weight| Param::new(weight)).collect(),
        };
        let node = Self {
            map,
            weights: controls.weights.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for Mix<F> {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let signals: Vec<AudioInput> = self
            .weights
            .iter()
            .map(|_| ports.audio_input(self.map))
            .collect();
        let weights: Vec<Control<Gain>> = self
            .weights
            .iter()
            .map(|cell| {
                Control::declare(
                    &mut ports,
                    cell.clone(),
                    Offset::Linear,
                    MixControls::MIN..=MixControls::MAX,
                )
            })
            .collect();
        let out = ports.audio_output(self.map);
        let processor = MixProcessor {
            ramps: weights
                .iter()
                .map(|weight| Ramp::new(weight.value()))
                .collect(),
            designed: weights
                .iter()
                .map(|weight| DesignedValues::new([weight.value()]))
                .collect(),
            idle: Idle::new(Latency::ZERO, Tail::None),
            signals,
            weights,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct MixProcessor {
    ramps: Vec<Ramp<f64>>,
    designed: Vec<DesignedValues<1>>,
    idle: Idle,
    signals: Vec<AudioInput>,
    weights: Vec<Control<Gain>>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for MixProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        // A node reports only once its ramps have arrived, so the frames skipped move nothing.
        self.idle.start_block(first, frames);
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = self.signals.iter().all(|&signal| inputs.is_silent(signal))
                && self.weights.iter().all(|weight| weight.is_silent(&inputs));
            let mut output = outputs.get_mut(self.out);
            let controls = if self.weights.iter().all(|weight| weight.is_silent(&inputs)) {
                ControlInputs::Silent
            } else {
                ControlInputs::Driven
            };
            for cell in Grid::new(GRID).reads(first, frames, controls) {
                let start = cell.range.start;
                let at_once = adding && start == 0;
                clear(&mut output, cell.range.clone());
                for (((ramp, designed), weight), &signal) in self
                    .ramps
                    .iter_mut()
                    .zip(&mut self.designed)
                    .zip(&self.weights)
                    .zip(&self.signals)
                {
                    if at_once {
                        // The cell alone: a control input is read from the next point of the grid
                        // on, as a node called from frame 0 reads it.
                        let value = weight.value();
                        if designed.update([value]) {
                            ramp.retarget_in(value, Samples::new(GRID));
                        }
                        ramp.jump_to_target();
                    }
                    if cell.on_grid {
                        let value = weight.value_at(&inputs, start);
                        if designed.update([value]) {
                            ramp.retarget_in(value, Samples::new(GRID));
                        }
                    }
                    let gain = ramp.block(Samples::new(cell.range.len()));
                    if !inputs.is_silent(signal) {
                        accumulate(&mut output, &inputs.get(signal), cell.range.clone(), &gain);
                    }
                }
            }
        }
        let arrived = self.ramps.iter().all(|ramp| !ramp.is_moving());
        if self.idle.rest(quiet && arrived, frames, || {}) {
            io.report_idle();
        }
    }
}
