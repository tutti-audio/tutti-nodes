//! What an author writes: the sound, and the node the app has.

use core::ops::Range;

use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float, Planes, PlanesMut};
use tutti_dsp_processor::StatefulProcessor;
use tutti_graph_controls::run_range;
use tutti_graph_node::{AudioInput, AudioInputs, PrepareError, RenderConfig};
use tutti_units::{Db, Latency, Samples, Tail};

use crate::controls::{EffectControls, ModulationSource};
use crate::runner::ControlPort;

/// The sound of an effect node: what runs on the audio thread.
///
/// The node owns a value of this type and its [`State`](Self::State), and hands the state to both
/// methods. Neither method may allocate, lock or wait.
///
/// See the [crate page](crate#examples) for a whole node, and [`StatefulProcessor`] for what a
/// state answers.
///
/// # Examples
///
/// The modulation of a control that the node applies cannot be asked for: only `per_frame` controls
/// are in [`BlockPart::modulation`].
///
/// ```compile_fail
/// use tutti_nodes_effect::{EffectControls, BlockPart, tutti_buffers::Float, tutti_units::Db};
/// use tutti_param::{Controls, Param};
///
/// #[derive(Clone, Controls, EffectControls)]
/// struct VolumeControls {
///     #[control(Linear, Db::new(-60.0)..=Db::new(0.0))]
///     volume: Param<Db>,
/// }
///
/// fn process<F: Float>(part: BlockPart<'_, '_, '_, F, VolumeControls>) {
///     let volume = part.modulation().volume;
/// }
/// ```
pub trait AudioEffect<F: Float>: Send + 'static {
    /// The controls it has.
    type Controls: EffectControls;
    /// What runs on from one block to the next; [`NoState`] if nothing does.
    ///
    /// The node asks it for the latency, the tail and whether it is at rest, and moves it on over
    /// skipped frames.
    type State: StatefulProcessor + 'static;

    /// Takes new values of the controls, in their units, modulation applied.
    ///
    /// Called once before the first block, after which the state jumps to where it was sent, and
    /// then only when a value differs from the one of the call before.
    fn set_controls(
        &mut self,
        state: &mut Self::State,
        values: &<Self::Controls as EffectControls>::Values,
    );

    /// Writes the output of one part of a block.
    ///
    /// While a value moves (a modulation input is driven, a control was written, or the state is
    /// ramping), a part is at most 16 frames and ends where the controls are read next.
    /// Otherwise it is the whole block. It is never longer than
    /// [`max_block`](RenderConfig::max_block): size a buffer of your own by that.
    fn process(&mut self, state: &mut Self::State, part: BlockPart<'_, '_, '_, F, Self::Controls>);
}

/// An effect node as the app has it and puts it in the graph: its controls, its channels and how
/// its effect is made.
///
/// Derive `Node` for it with `#[derive(AudioEffectNode)]`. The first type parameter of the type, if
/// it has one, is the sample type. See the [crate page](crate#examples) for an example.
pub trait AudioEffectNode<F: Float> {
    /// The sound.
    type Effect: AudioEffect<F>;

    /// Returns the controls: clones of the parameters the app holds.
    fn controls(&self) -> <Self::Effect as AudioEffect<F>>::Controls;

    /// Returns the channels of the signal, and of the side chain.
    fn input_channels(&self) -> ChannelMap;

    /// Returns the channels of the output: those of the input, unless the node says otherwise.
    fn output_channels(&self) -> ChannelMap {
        self.input_channels()
    }

    /// Returns whether the node has a second audio input, which [`BlockPart::run`] hands over.
    fn has_side_chain(&self) -> bool {
        false
    }

    /// Makes the effect and its state for a graph of `config`: the call that may allocate.
    ///
    /// `channels` are those of the signal, as [`input_channels`](Self::input_channels) answers
    /// them. They are passed in because a node written for every sample type cannot call that
    /// method on itself without naming one.
    ///
    /// # Errors
    ///
    /// Whatever keeps the node from being prepared.
    #[allow(clippy::type_complexity)]
    fn new_effect(
        &self,
        config: &RenderConfig,
        channels: ChannelMap,
    ) -> Result<(Self::Effect, <Self::Effect as AudioEffect<F>>::State), PrepareError>;
}

/// The state of an effect that remembers nothing: no latency, no tail, always at rest.
///
/// # Examples
///
/// ```
/// use tutti_nodes_effect::{NoState, StatefulProcessor};
///
/// assert!(NoState.is_at_rest());
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NoState;

impl StatefulProcessor for NoState {
    fn latency(&self) -> Latency {
        Latency::ZERO
    }

    fn tail(&self, _: Db) -> Tail {
        Tail::None
    }

    fn is_ramping(&self) -> bool {
        false
    }

    fn jump_to_target(&mut self) {}

    fn is_at_rest(&self) -> bool {
        true
    }

    fn advance(&mut self, _: Samples) {}

    fn reset(&mut self) {}
}

/// One part of a block: the whole of it while nothing moves, else at most 16 frames, up to the
/// next point where the controls are read.
///
/// See the [crate page](crate#examples) for an example.
pub struct BlockPart<'s, 'a, 'b, F: Float, C: EffectControls> {
    pub(crate) input: &'s Planes<'b, F>,
    pub(crate) output: &'s mut PlanesMut<'a, F>,
    pub(crate) range: Range<usize>,
    pub(crate) side_chain: Option<AudioInput>,
    pub(crate) port_indices: &'s C::PortIndices,
    pub(crate) ports: &'s [Box<dyn ControlPort<F>>],
    pub(crate) inputs: &'s AudioInputs<'s, 'b, F>,
}

impl<F: Float, C: EffectControls> core::fmt::Debug for BlockPart<'_, '_, '_, F, C> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("BlockPart")
            .field("range", &self.range)
            .finish_non_exhaustive()
    }
}

impl<'s, F: Float, C: EffectControls> BlockPart<'s, '_, '_, F, C> {
    /// Returns the modulation inputs of the `per_frame` controls over the part.
    #[must_use]
    pub fn modulation(&self) -> C::Modulations<'s, F> {
        C::modulations(
            self.port_indices,
            ModulationSource {
                ports: self.ports,
                inputs: self.inputs,
                start: self.range.start,
                end: self.range.end,
            },
        )
    }

    /// Runs `process` on the part: a block of the signal and the output, and the side chain.
    /// A node without a side chain gets the signal in its place.
    ///
    /// If `process` answers that the widths do not fit, the output is silence.
    pub fn run(
        self,
        process: impl FnOnce(&mut Block<'_, F>, Planes<'_, F>) -> Result<(), BlockMismatch>,
    ) {
        let (inputs, side_chain, range) = (self.inputs, self.side_chain, self.range);
        run_range(self.input, self.output, range.clone(), |block| {
            let side = match side_chain {
                Some(port) => inputs.get(port).slice(range),
                None => block.input(),
            };
            process(block, side)
        });
    }
}
