//! The crossfade node.

use crate::weigh::{GRID, accumulate, clear};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_interpolation::{FadeLaw, Ramp};
use tutti_graph_controls::{Control, DesignedValues, Grid, Ports};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::{Controls, Param};
use tutti_units::{Latency, Normalized, Samples, Tail};

/// The fader of a [`Crossfade`] node.
///
/// Clones are the same fader, so any thread can have one.
#[derive(Clone, Debug, Controls)]
pub struct CrossfadeControls {
    /// Where the fader is: 0 gives the first signal alone, and 1 the second alone.
    pub position: Param<Normalized>,
}

/// Fades from one signal to another, as the crossfader of a DJ mixer does.
///
/// The position says how far: 0 is the first signal alone, 1 the second alone. A new position is
/// reached in a short glide. See [Changing a control](crate#changing-a-control).
///
/// # Which law?
///
/// A [`FadeLaw`], chosen when the node is made, says how loud each signal is in between:
///
/// - [`FadeLaw::EqualPower`] is for two different sounds, which keep their loudness. In the middle
///   each is 3 dB down (a factor of 1/sqrt(2)), and the squares of the two factors sum to 1.
/// - [`FadeLaw::EqualAmplitude`] is for two versions of one sound, such as a dry and a filtered
///   one. In the middle each is at one half, and the two factors sum to 1.
///
/// The factors are those of [`FadeLaw::gains_at`].
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the first signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the second signal, with the same channels |
/// | audio input 2 | the position control input, mono: what to add to the position |
/// | audio output 0 | the blend, with the signals' channels |
///
/// # Latency, tail and idle
///
/// The node has no latency and no tail. It rests once every input is silent and the glide is over.
/// Moving the position wakes it.
///
/// # Examples
///
/// Halfway between two unrelated sounds, here by running the node alone, without a graph:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_gain::{Crossfade, FadeLaw};
/// use tutti_units::Normalized;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let middle = Normalized::new(0.5).unwrap();
/// let (mut fade, _fader) = Crossfade::<f32>::new(ChannelMap::MONO, FadeLaw::EqualPower, middle);
///
/// let mut rig = NodeRig::prepare(&mut fade, RenderConfig::default())?;
/// let [first, _second, _control] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(first).plane_mut(0).fill(1.0);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), start)?;
///
/// // The first sound is at 1/sqrt(2): half its power.
/// let half_power = core::f32::consts::FRAC_1_SQRT_2;
/// assert!((rig.audio_output(out).plane(0)[63] - half_power).abs() < 1e-6);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Crossfade<F> {
    map: ChannelMap,
    law: FadeLaw,
    position: Param<Normalized>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Crossfade<F> {
    /// Creates a crossfade between two signals with the channels of `map`, and its fader.
    ///
    /// It starts at `position`, with no glide.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_gain::{Crossfade, FadeLaw};
    /// use tutti_units::Normalized;
    ///
    /// let first = Normalized::new(0.0).unwrap();
    /// let (_node, fader) = Crossfade::<f32>::new(ChannelMap::STEREO, FadeLaw::EqualPower, first);
    /// fader.position.store(Normalized::new(1.0).unwrap()); // over to the second signal
    /// ```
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
            idle: Idle::new(Latency::ZERO, Tail::None),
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
