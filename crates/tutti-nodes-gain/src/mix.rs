//! The mix node.

use crate::weigh::{GRID, accumulate, clear};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_interpolation::Ramp;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, ControlInputs, DesignedValues, Grid, Ports};
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param};
use tutti_units::{Gain, Samples, Tail};

/// The cells an app writes to move a [`Mix`], one weight per input in the order of the inputs;
/// clones share the cells.
#[derive(Clone, Debug, Controls)]
pub struct MixControls {
    /// The weight of each input. A control input adds to it, and the sum is kept between
    /// [`MIN`](Self::MIN) and [`MAX`](Self::MAX).
    pub weights: Vec<Param<Gain>>,
}

impl MixControls {
    /// The lowest weight, -16: the signal inverted and sixteen times as loud.
    pub const MIN: Gain = Gain::new(-16.0);

    /// The highest weight, 16.
    pub const MAX: Gain = Gain::new(16.0);
}

/// A sum of signals, each times its own weight.
///
/// # Ports
///
/// For `N` weights given to [`new`](Self::new) the declaration is, in this order:
///
/// 1. audio inputs 0 to `N - 1`: the signals, each of the [`ChannelMap`] given to `new`;
/// 2. audio inputs `N` to `2N - 1`: one weight control input per signal, mono, an offset added to
///    that signal's weight;
/// 3. audio output 0: the sum, of the signals' map.
///
/// A control input left unwired reads silence, which moves nothing. With no weights the node has
/// the output alone and writes silence.
///
/// # Controls
///
/// The output is the sum over the signals of the signal times its weight. A weight is a
/// [`Gain`] from [`MixControls::MIN`] up to [`MixControls::MAX`]: a negative weight inverts the
/// signal, and the weights are not normalised, so a node of `N` equal weights of 1 adds the
/// signals.
///
/// Each weight is aimed at every frame that is a multiple of [`GRID`] (counted from frame 0 of the
/// graph's outputs, so the output does not depend on where the blocks were cut), at the value its
/// control has at that frame, and moves in a straight line (`tutti_dsp_interpolation::Ramp`) to it
/// in [`GRID`] frames. With every weight's control input silent the cells are read once a block, at
/// its first such frame, so a write made while a block renders is heard from the next one on. A
/// control input that is NaN or infinite at that frame moves nothing.
///
/// # Latency, tail and idle
///
/// The latency is none. The tail is none: with every signal and every control input silent, and
/// every weight arrived at its aim, the node reports idle. A write to a cell wakes a skipped node
/// (`Processor::wakes`), so from the write's block on it plays as a node called all along does, the
/// ramps the write starts with it. A node first called past frame 0 takes the weights to their aims
/// at once.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_gain::Mix;
/// use tutti_units::Gain;
///
/// let (mut mix, controls) = Mix::<f32>::new(ChannelMap::STEREO, &[Gain::UNITY, Gain::new(0.5)]);
/// controls.weights[1].store(Gain::new(0.25));
/// let (declaration, _processor) = prepare_alone(&mut mix, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 4);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Mix<F> {
    map: ChannelMap,
    weights: Vec<Param<Gain>>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Mix<F> {
    /// A mix of `weights.len()` signals of `map`, the weight of each as given, and the cells that
    /// move the weights.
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
            idle: Idle::new(Tail::None),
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
