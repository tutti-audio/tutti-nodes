//! The crossfade node.

use crate::weigh::{GRID, accumulate, clear};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_interpolation::{FadeLaw, Ramp};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports};
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param};
use tutti_units::{Normalized, Samples, Tail};

/// The cell an app writes to move a [`Crossfade`]; clones share the cell.
#[derive(Clone, Debug, Controls)]
pub struct CrossfadeControls {
    /// The position of the fade: 0 is the first signal alone and 1 the second alone. A control
    /// input adds to it, and the sum is kept between 0 and 1.
    pub position: Param<Normalized>,
}

/// A blend of two signals by a position, under a fade law chosen when it is built.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the first signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the second signal, of the same map;
/// 3. audio input 2: the position control input, mono, an offset added to the position;
/// 4. audio output 0: the blend, of the signals' map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The output is the first signal times `out` plus the second times `in`, where `(out, in)` are the
/// gains `tutti_dsp_interpolation::FadeLaw::gains_at` gives at the position: at position 0 the first
/// signal alone and at 1 the second alone, and between them a smootherstep of the position under
/// [`FadeLaw::EqualAmplitude`] (the gains sum to 1, so two copies of one signal come through at
/// their level; 0.5 at the middle) or [`FadeLaw::EqualPower`] (the squares of the gains sum to 1, so
/// two unrelated signals keep their loudness; each is 1/sqrt(2), 3.01 dB down, at the middle).
/// The law is read at the position as it is, with no rounding.
///
/// The gains are aimed at every frame that is a multiple of [`GRID`] (counted from frame 0 of the
/// graph's outputs, so the output does not depend on where the blocks were cut), at the position the
/// control has at that frame, and each moves in a straight line (`tutti_dsp_interpolation::Ramp`) to
/// its aim in [`GRID`] frames. A control input that is NaN or infinite at that frame moves nothing.
///
/// # Latency, tail and idle
///
/// The latency is none. The tail is none: with both signals and the control input silent, and the
/// gains arrived at their aim, the node reports idle. A write to the cell wakes a skipped node
/// (`Processor::wakes`), so from the write's block on it plays as a node called all along does, the
/// ramps the write starts with it. A node first called past frame 0 takes the gains to their aim at
/// once.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_interpolation::FadeLaw;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_gain::Crossfade;
/// use tutti_units::Normalized;
///
/// let (mut fade, controls) = Crossfade::<f32>::new(
///     ChannelMap::STEREO,
///     FadeLaw::EqualPower,
///     Normalized::new(0.0).unwrap(),
/// );
/// controls.position.store(Normalized::new(0.5).unwrap());
/// let (declaration, _processor) = prepare_alone(&mut fade, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 3);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Crossfade<F> {
    map: ChannelMap,
    law: FadeLaw,
    position: Param<Normalized>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Crossfade<F> {
    /// A crossfade of two signals of `map` under `law`, at `position`, and the cell that moves it.
    #[must_use]
    pub fn new(map: ChannelMap, law: FadeLaw, position: Normalized) -> (Self, CrossfadeControls) {
        let controls = CrossfadeControls {
            position: Param::new(position),
        };
        let node = Self {
            map,
            law,
            position: controls.position.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for Crossfade<F> {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let first = ports.audio_input(self.map);
        let second = ports.audio_input(self.map);
        let position = Control::declare(
            &mut ports,
            self.position.clone(),
            Offset::Linear,
            Normalized::MIN..=Normalized::MAX,
        );
        let out = ports.audio_output(self.map);
        let (first_gain, second_gain) = self.law.gains_at::<f64>(position.value());
        let processor = CrossfadeProcessor {
            law: self.law,
            first_gain: Ramp::new(first_gain),
            second_gain: Ramp::new(second_gain),
            designed: DesignedValues::new([position.value()]),
            idle: Idle::new(Tail::None),
            first,
            second,
            position,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct CrossfadeProcessor {
    law: FadeLaw,
    first_gain: Ramp<f64>,
    second_gain: Ramp<f64>,
    designed: DesignedValues<1>,
    idle: Idle,
    first: AudioInput,
    second: AudioInput,
    position: Control<Normalized>,
    out: AudioOutput,
}

impl CrossfadeProcessor {
    /// Moves the gains to those of `position` in [`GRID`] frames, unless they are aimed there.
    fn aim(&mut self, position: f64) {
        if self.designed.update([position]) {
            let (out, incoming) = self.law.gains_at::<f64>(position);
            let steps = Samples::new(GRID);
            self.first_gain.retarget_in(out, steps);
            self.second_gain.retarget_in(incoming, steps);
        }
    }
}

impl<F: Float> Processor<F> for CrossfadeProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        // A node reports only once its ramps have arrived, so the frames skipped move nothing.
        self.idle.start_block(first, frames);
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            let (first_silent, second_silent) =
                (inputs.is_silent(self.first), inputs.is_silent(self.second));
            quiet = first_silent && second_silent && self.position.is_silent(&inputs);
            let (first_in, second_in) = (inputs.get(self.first), inputs.get(self.second));
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                let at_once = adding && start == 0;
                if at_once {
                    // The cell alone: a control input is read from the next point of the grid on,
                    // as a node called from frame 0 reads it.
                    self.aim(self.position.value());
                    self.first_gain.jump_to_target();
                    self.second_gain.jump_to_target();
                }
                if cell.on_grid {
                    self.aim(self.position.value_at(&inputs, start));
                }
                let length = Samples::new(cell.range.len());
                let (first_block, second_block) = (
                    self.first_gain.block(length),
                    self.second_gain.block(length),
                );
                clear(&mut output, cell.range.clone());
                if !first_silent {
                    accumulate(&mut output, &first_in, cell.range.clone(), &first_block);
                }
                if !second_silent {
                    accumulate(&mut output, &second_in, cell.range, &second_block);
                }
            }
        }
        let arrived = !self.first_gain.is_moving() && !self.second_gain.is_moving();
        if self.idle.rest(quiet && arrived, frames, || {}) {
            io.report_idle();
        }
    }
}
