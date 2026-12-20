//! The crossfade node.

use crate::weigh::{GRID, accumulate, clear};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::{FadeLaw, Ramp};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_control::{Aimed, Control, Grid, Offset};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{Normalized, Samples, Tail};

/// The cell an app writes to move a [`Crossfade`]; clones share the cell.
#[derive(Clone, Debug)]
pub struct CrossfadeControls {
    /// The position of the fade: 0 is the first signal alone and 1 the second alone. A control
    /// input adds to it, and the sum is kept between 0 and 1.
    pub position: Param<Normalized>,
}

/// The positions the fade law is read at: a position is rounded to a multiple of `1 / STEPS`.
const STEPS: usize = 1024;

/// The gains of the first and the second signal at `position`, from `law`.
///
/// `FadeLaw::gains` is the gain at frame `k` of an `n`-frame fade, at the position `(k + 1) / (n +
/// 1)`; a fade of `STEPS - 1` frames has the positions `1 / STEPS` up to `(STEPS - 1) / STEPS`, and
/// the two ends of the law are the signals alone.
fn gains(law: FadeLaw, position: f64) -> (f64, f64) {
    // `position` is in 0..=1, so the product is in 0..=STEPS.
    let step = (position * STEPS as f64).round() as usize;
    match step {
        0 => (1.0, 0.0),
        STEPS => (0.0, 1.0),
        _ => law.gains::<f64>(Samples::new(step - 1), Samples::new(STEPS - 1)),
    }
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
/// gains `tutti_dsp_interpolation::FadeLaw::gains` gives at the position: at position 0 the first
/// signal alone and at 1 the second alone, and between them a smootherstep of the position under
/// [`FadeLaw::EqualAmplitude`] (the gains sum to 1, so two copies of one signal come through at
/// their level; 0.5 at the middle) or [`FadeLaw::EqualPower`] (the squares of the gains sum to 1, so
/// two unrelated signals keep their loudness; each is 1/sqrt(2), 3.01 dB down, at the middle).
/// The law is read at the position rounded to a multiple of 1/1024.
///
/// The gains are aimed at every frame that is a multiple of [`GRID`] (counted from frame 0 of the
/// graph's outputs, so the output does not depend on where the blocks were cut), at the position the
/// control has at that frame, and each moves in a straight line (`tutti_dsp_interpolation::Ramp`) to
/// its aim in [`GRID`] frames. A control input that is NaN or infinite at that frame moves nothing.
///
/// # Latency, tail and idle
///
/// The latency is none. The tail is none: with both signals and the control input silent, and the
/// gains arrived at their aim, the node reports idle. The first call after a skip takes the gains
/// to their aim at once.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_interpolation::FadeLaw;
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_gain::Crossfade;
/// use tutti_units::Normalized;
///
/// let (mut fade, controls) = Crossfade::<f32>::new(
///     ChannelMap::STEREO,
///     FadeLaw::EqualPower,
///     Normalized::new(0.0).unwrap(),
/// );
/// controls.position.store(Normalized::new(0.5).unwrap());
/// let (declaration, _processor) = fade.prepare(&RenderConfig::default())?;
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
        _config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let first = ports.audio_input(self.map);
        let second = ports.audio_input(self.map);
        let position = Control::declare(
            &mut ports,
            self.position.clone(),
            Offset::Linear,
            Normalized::MIN..=Normalized::MAX,
        );
        let out = ports.audio_output(self.map);
        let (first_gain, second_gain) = gains(self.law, position.value());
        let processor = CrossfadeProcessor {
            law: self.law,
            first_gain: Ramp::new(first_gain),
            second_gain: Ramp::new(second_gain),
            aimed: Aimed::new([position.value()]),
            idle: Idle::new(Tail::None),
            first,
            second,
            position,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

struct CrossfadeProcessor {
    law: FadeLaw,
    first_gain: Ramp<f64>,
    second_gain: Ramp<f64>,
    aimed: Aimed<1>,
    idle: Idle,
    first: AudioInput,
    second: AudioInput,
    position: Control<Normalized>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for CrossfadeProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let resumed = self.idle.resumed();
        let (first, frames) = (io.output_frame(), io.block_frames());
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
                let first_after_skip = resumed && start == 0;
                if cell.on_grid || first_after_skip {
                    let position = self.position.at(&inputs, start);
                    if self.aimed.moved([position]) {
                        let (out, incoming) = gains(self.law, position);
                        let steps = Samples::new(GRID);
                        self.first_gain.retarget_in(out, steps);
                        self.second_gain.retarget_in(incoming, steps);
                    }
                    if first_after_skip {
                        self.first_gain.jump_to_target();
                        self.second_gain.jump_to_target();
                    }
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
