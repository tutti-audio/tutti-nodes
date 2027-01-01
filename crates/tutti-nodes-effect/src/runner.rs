//! What every effect node does besides its sound: ports, the grid, the first block, rest.

use core::ops::{Range, RangeInclusive};

use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_dsp_processor::{Input, Ran, SilenceSkipper, StatefulProcessor};
use tutti_graph_controls::{Choice, Control, Fits, Grid, Ports};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioInputs, AudioOutput, Declaration, Io, PrepareContext, PrepareError, Processor,
};
use tutti_param::{Param, ParamValue, Stepped};
use tutti_units::{Latency, Quantity, Samples, Tail};

use crate::controls::{EffectControls, PortList, ValuesInOrder};
use crate::effect::{AudioEffect, AudioEffectNode, BlockPart};

/// Every how many output frames the controls are read.
const GRID_FRAMES: usize = 16;

/// One control's port, whatever its unit.
pub(crate) trait ControlPort<F: Float>: Send {
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool;
    fn value(&self) -> f64;
    fn value_at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> f64;
    fn modulation<'b>(
        &self,
        inputs: &AudioInputs<'_, 'b, F>,
        frames: Range<usize>,
    ) -> Modulation<'b, F>;
}

struct NumberPort<U: ParamValue> {
    control: Control<U>,
    is_per_frame: bool,
}

impl<F: Float, U: ParamValue + Quantity + Send + Sync + 'static> ControlPort<F> for NumberPort<U> {
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.control.is_silent(inputs)
    }

    fn value(&self) -> f64 {
        self.control.value()
    }

    fn value_at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> f64 {
        if self.is_per_frame {
            self.control.value()
        } else {
            self.control.value_at(inputs, frame)
        }
    }

    fn modulation<'b>(
        &self,
        inputs: &AudioInputs<'_, 'b, F>,
        frames: Range<usize>,
    ) -> Modulation<'b, F> {
        self.control.modulation(inputs, frames)
    }
}

struct ChoicePort<S: Stepped>(Choice<S>);

impl<F: Float, S: Stepped + Send + Sync + 'static> ControlPort<F> for ChoicePort<S> {
    fn is_silent(&self, _: &AudioInputs<'_, '_, F>) -> bool {
        true
    }

    fn value(&self) -> f64 {
        self.0.step()
    }

    fn value_at(&self, _: &AudioInputs<'_, '_, F>, _: usize) -> f64 {
        self.0.step()
    }

    // A choice has no `per_frame`, so the derive asks none for its modulation.
    fn modulation<'b>(&self, _: &AudioInputs<'_, 'b, F>, _: Range<usize>) -> Modulation<'b, F> {
        Modulation {
            law: Offset::Linear,
            frames: &[],
        }
    }
}

/// The controls of a prepared node: their ports, and the values the effect last had.
struct PreparedControls<F: Float, C: EffectControls> {
    ports: Vec<Box<dyn ControlPort<F>>>,
    /// What the effect last had, in the order of the ports.
    applied_values: Vec<f64>,
    values: C::Values,
    port_indices: C::PortIndices,
}

/// Fills the ports as the controls are listed.
struct DeclaredPorts<'p, F: Float> {
    declaration: &'p mut Ports,
    ports: Vec<Box<dyn ControlPort<F>>>,
    /// The first control whose range is reversed or has a NaN: its port index and its ends.
    refused_range: Option<(usize, f64, f64)>,
}

impl<F: Float> PortList for DeclaredPorts<'_, F> {
    fn number<L: Fits<U>, U>(
        &mut self,
        cell: &Param<U>,
        law: L,
        range: RangeInclusive<U>,
        is_per_frame: bool,
    ) where
        U: ParamValue + Quantity + Send + Sync + 'static,
    {
        let (low, high) = (range.start().get(), range.end().get());
        // `Control::declare` panics on a reversed range or a NaN end, and a node fails to prepare
        // instead. The ports after it are of no use, as the node is not made.
        if low.partial_cmp(&high).is_none_or(|order| order.is_gt()) {
            self.refused_range
                .get_or_insert((self.ports.len(), low, high));
            return;
        }
        let control = Control::declare(self.declaration, cell.clone(), law, range);
        self.ports.push(Box::new(NumberPort {
            control,
            is_per_frame,
        }));
    }

    fn choice<S: Stepped + Send + Sync + 'static>(&mut self, cell: &Param<S>) {
        let choice = self.declaration.choice(cell.clone());
        self.ports.push(Box::new(ChoicePort(choice)));
    }
}

impl<F: Float, C: EffectControls> PreparedControls<F, C> {
    /// Reads every control, with its modulation at `frame` or bare, and answers whether a value
    /// differs from the one the effect had.
    fn read(&mut self, inputs: Option<(&AudioInputs<'_, '_, F>, usize)>) -> bool {
        let mut has_changes = false;
        for (port, applied) in self.ports.iter().zip(&mut self.applied_values) {
            let value = inputs.map_or_else(
                || port.value(),
                |(inputs, frame)| port.value_at(inputs, frame),
            );
            if value.to_bits() != applied.to_bits() {
                has_changes = true;
                *applied = value;
            }
        }
        if has_changes {
            C::read_values(
                &mut self.values,
                &mut ValuesInOrder::new(&self.applied_values),
            );
        }
        has_changes
    }

    /// Whether a control has a value the effect has not had.
    fn has_new_values(&self) -> bool {
        self.ports
            .iter()
            .zip(&self.applied_values)
            .any(|(port, applied)| port.value().to_bits() != applied.to_bits())
    }

    fn is_driven(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        !self.ports.iter().all(|port| port.is_silent(inputs))
    }
}

struct EffectProcessor<F: Float, E: AudioEffect<F>> {
    effect: E,
    state: SilenceSkipper<E::State>,
    controls: PreparedControls<F, E::Controls>,
    /// Reports to the graph and counts the frames not called for; `state` decides.
    idle: Idle,
    signal: AudioInput,
    side_chain: Option<AudioInput>,
    output: AudioOutput,
}

/// The body of `Node::prepare` for an [`AudioEffectNode`], which `#[derive(AudioEffectNode)]`
/// writes.
#[doc(hidden)]
pub fn prepare_effect<F: Float, N: AudioEffectNode<F>>(
    node: &N,
    context: &mut PrepareContext<'_>,
) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
    let rate = context.config().sample_rate();
    let channels: ChannelMap = node.input_channels();
    let (mut effect, mut state) = node.new_effect(context.config(), channels)?;
    let control_params = node.controls();
    let mut declaration = Ports::new();
    let signal = declaration.audio_input(channels);
    let side_chain = node
        .has_side_chain()
        .then(|| declaration.audio_input(channels));
    let mut list = DeclaredPorts {
        declaration: &mut declaration,
        ports: Vec::new(),
        refused_range: None,
    };
    control_params.list_ports(rate, &mut list);
    let DeclaredPorts {
        ports,
        refused_range,
        ..
    } = list;
    if let Some((port_index, low, high)) = refused_range {
        return Err(PrepareError::failed(format!(
            "control {port_index} has no range from {low} up to {high}"
        )));
    }
    let output = declaration.audio_output(node.output_channels());

    let applied_values: Vec<f64> = ports.iter().map(|port| port.value()).collect();
    let mut controls = PreparedControls::<F, <N::Effect as AudioEffect<F>>::Controls> {
        values: control_params.values(),
        port_indices: control_params.port_indices(&mut 0),
        ports,
        applied_values,
    };
    <<N::Effect as AudioEffect<F>>::Controls as EffectControls>::read_values(
        &mut controls.values,
        &mut ValuesInOrder::new(&controls.applied_values),
    );
    effect.set_controls(&mut state, &controls.values);
    state.jump_to_target();
    declaration.set_latency(state.latency());

    Ok(declaration.finish(EffectProcessor {
        effect,
        state: SilenceSkipper::new(state, Idle::FLOOR),
        controls,
        idle: Idle::new(Latency::ZERO, Tail::None),
        signal,
        side_chain,
        output,
    }))
}

impl<F: Float, E: AudioEffect<F>> Processor<F> for EffectProcessor<F, E> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let Self {
            effect,
            state: skipper,
            controls,
            idle,
            signal,
            side_chain,
            output,
        } = self;
        let (first, frames) = (io.output_frame(), io.block_frames());
        let is_added = idle.is_first_call() && first.get() > 0;
        let not_called = idle.start_block(first, frames);
        // A node added late takes its controls before it moves on over the frames before it was
        // there: a phase or a ramp then runs those frames at the values written.
        if is_added {
            skipper.change(|state| {
                if controls.read(None) {
                    effect.set_controls(state, &controls.values);
                }
                state.jump_to_target();
            });
        }

        if not_called != Samples::ZERO {
            // Silence, as far as this node knows: it had reported. Where the skipper does not skip
            // it, the state is moved on here.
            let _ = skipper.run(not_called, Input::Silent, |state| state.advance(not_called));
        }

        let (inputs, mut outputs) = io.audio();
        let is_driven = controls.is_driven(&inputs);
        let is_silent = inputs.is_silent(*signal)
            && side_chain.is_none_or(|port| inputs.is_silent(port))
            && !is_driven;

        let has_new_values = is_driven || controls.has_new_values();
        {
            let input = inputs.get(*signal);
            let mut output = outputs.get_mut(*output);
            let block = |state: &mut E::State| {
                // With no input driven, no new value and no ramp under way, nothing moves in this
                // block: there is nothing to read, and the effect takes the block whole.
                if !has_new_values && !state.is_ramping() && frames != Samples::ZERO {
                    effect.process(
                        state,
                        BlockPart {
                            input: &input,
                            output: &mut output,
                            range: 0..frames.get(),
                            side_chain: *side_chain,
                            port_indices: &controls.port_indices,
                            ports: &controls.ports,
                            inputs: &inputs,
                        },
                    );
                    return;
                }
                let mut has_read = false;
                for cell in Grid::new(GRID_FRAMES).cells(first, frames) {
                    // With no input driven, nothing moves after the first read of the block.
                    if cell.on_grid && (is_driven || !has_read) {
                        has_read = true;
                        if controls.read(Some((&inputs, cell.range.start))) {
                            effect.set_controls(state, &controls.values);
                        }
                    }
                    effect.process(
                        state,
                        BlockPart {
                            input: &input,
                            output: &mut output,
                            range: cell.range,
                            side_chain: *side_chain,
                            port_indices: &controls.port_indices,
                            ports: &controls.ports,
                            inputs: &inputs,
                        },
                    );
                }
            };
            // A new value goes through `change`, which runs the block and counts the silence again.
            let ran = if has_new_values {
                skipper.change(block);
                Ran::Processed
            } else {
                let input = if is_silent {
                    Input::Silent
                } else {
                    Input::Sound
                };
                skipper.run(frames, input, block)
            };
            if ran == Ran::Skipped {
                output.silence();
            }
        }

        // A block of no frames asks whether the next silent one is skipped, so that the node
        // reports at the end of this call. It moves nothing.
        let is_resting = is_silent
            && !controls.has_new_values()
            && skipper.run(Samples::ZERO, Input::Silent, |_| {}) == Ran::Skipped;
        if idle.rest(is_resting, frames, || {}) {
            io.report_idle();
        }
    }
}
