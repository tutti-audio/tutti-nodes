//! What every effect node does besides its sound: ports, the grid, gliding, the first block, rest.

use core::ops::{Range, RangeInclusive};

use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_dsp_processor::{Input, Ran, SilenceSkipper, StatefulProcessor};
use tutti_graph_controls::{Choice, Control, ControlInputs, Grid, Ports};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioInputs, AudioOutput, Declaration, Io, PrepareContext, PrepareError, Processor,
};
use tutti_param::{Param, ParamValue, Stepped};
use tutti_units::{Latency, Quantity, Samples, Seconds, Tail};

use crate::controls::{Change, EffectControls, PortList, ValuesInOrder};
use crate::effect::{AudioEffect, AudioEffectNode, Stretch};

/// Every how many output frames the controls are read.
const GRID_FRAMES: usize = 16;

/// How long a gliding control takes to a new value.
const GLIDE_TIME: Seconds = Seconds::new(0.01);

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

/// What is left of a change the node is gliding: added to the value, or in octaves and decibels
/// multiplied into it or added to it, and shrinking to nothing.
#[derive(Clone, Copy)]
struct Glide {
    law: Offset,
    /// An angle in degrees, which glides the short way round.
    is_circular: bool,
    change: Change,
    last_value: f64,
    distance: f64,
    frames_left: usize,
}

impl Glide {
    fn new(law: Offset, is_circular: bool, change: Change) -> Self {
        Self {
            law,
            is_circular,
            change,
            last_value: 0.0,
            distance: 0.0,
            frames_left: 0,
        }
    }

    fn offset(&self, total: usize) -> f64 {
        self.distance * (self.frames_left as f64 / total as f64)
    }

    /// Takes the value as the app has it now; `frames` have passed since the last reading.
    fn read(&mut self, value: f64, frames: usize, total: usize) {
        self.frames_left = self.frames_left.saturating_sub(frames);
        if value != self.last_value {
            let distance = match self.law {
                Offset::Octaves if self.last_value > 0.0 && value > 0.0 => {
                    (self.last_value / value).log2() + self.offset(total)
                }
                Offset::Octaves => 0.0,
                _ => self.last_value + self.offset(total) - value,
            };
            self.distance = if self.is_circular {
                shortest_way(distance)
            } else {
                distance
            };
            self.frames_left = total;
            self.last_value = value;
        }
    }

    fn apply(&self, value: f64, total: usize) -> f64 {
        if self.frames_left == 0 {
            return value;
        }
        match self.law {
            Offset::Octaves => value * 2_f64.powf(self.offset(total)),
            _ if self.is_circular => shortest_way(value + self.offset(total)),
            _ => value + self.offset(total),
        }
    }
}

/// The angle in degrees in `-180..180` that is `degrees` turned by whole turns.
fn shortest_way(degrees: f64) -> f64 {
    (degrees + 180.0).rem_euclid(360.0) - 180.0
}

/// The controls of a prepared node: their ports, and the values the effect last had.
struct PreparedControls<F: Float, C: EffectControls> {
    ports: Vec<Box<dyn ControlPort<F>>>,
    glides: Vec<Glide>,
    /// What the effect last had, in the order of the ports.
    applied_values: Vec<f64>,
    values: C::Values,
    places: C::Places,
    glide_frames: usize,
    frames_since_read: usize,
}

/// Fills the ports as the controls are listed.
struct DeclaredPorts<'p, F: Float> {
    declaration: &'p mut Ports,
    ports: Vec<Box<dyn ControlPort<F>>>,
    glides: Vec<Glide>,
}

impl<F: Float> PortList for DeclaredPorts<'_, F> {
    fn number<U>(
        &mut self,
        cell: &Param<U>,
        law: Offset,
        range: RangeInclusive<U>,
        is_per_frame: bool,
        change: Change,
    ) where
        U: ParamValue + Quantity + Send + Sync + 'static,
    {
        let control = Control::declare(self.declaration, cell.clone(), law, range);
        self.ports.push(Box::new(NumberPort {
            control,
            is_per_frame,
        }));
        self.glides.push(Glide::new(law, U::CIRCULAR, change));
    }

    fn choice<S: Stepped + Send + Sync + 'static>(&mut self, cell: &Param<S>) {
        let choice = self.declaration.choice(cell.clone());
        self.ports.push(Box::new(ChoicePort(choice)));
        self.glides
            .push(Glide::new(Offset::Linear, false, Change::Steps));
    }
}

/// What a reading changed.
#[derive(Clone, Copy, Default)]
struct Reading {
    /// A value differs from the one the effect had.
    has_changes: bool,
    /// And it is of a control that the state ramps or takes at once.
    has_other_changes: bool,
}

impl<F: Float, C: EffectControls> PreparedControls<F, C> {
    /// Reads every control, with its modulation at `frame` or bare.
    fn read(&mut self, inputs: Option<(&AudioInputs<'_, '_, F>, usize)>) -> Reading {
        let total = self.glide_frames;
        let mut reading = Reading::default();
        let controls = self.ports.iter().zip(&mut self.glides);
        for ((port, glide), applied) in controls.zip(&mut self.applied_values) {
            let read =
                |bare: f64| inputs.map_or(bare, |(inputs, frame)| port.value_at(inputs, frame));
            let value = if glide.change == Change::Glides {
                let bare = port.value();
                glide.read(bare, self.frames_since_read, total);
                glide.apply(read(bare), total)
            } else {
                inputs.map_or_else(
                    || port.value(),
                    |(inputs, frame)| port.value_at(inputs, frame),
                )
            };
            if value.to_bits() != applied.to_bits() {
                reading.has_changes = true;
                reading.has_other_changes |= glide.change != Change::Glides;
                *applied = value;
            }
        }
        self.frames_since_read = 0;
        if reading.has_changes {
            C::read_values(
                &mut self.values,
                &mut ValuesInOrder::new(&self.applied_values),
            );
        }
        reading
    }

    /// Whether a control has a value the effect has not had, or a glide is on its way.
    fn has_new_values(&self) -> bool {
        self.is_gliding()
            || self
                .ports
                .iter()
                .zip(&self.applied_values)
                .any(|(port, applied)| port.value().to_bits() != applied.to_bits())
    }

    /// Whether a gliding control is on its way, so that it moves at the points of the grid with
    /// nothing written.
    fn has_glide_to_run(&self) -> bool {
        self.is_gliding()
            || self.ports.iter().zip(&self.glides).any(|(port, glide)| {
                glide.change == Change::Glides
                    && port.value().to_bits() != glide.last_value.to_bits()
            })
    }

    fn is_gliding(&self) -> bool {
        self.glides.iter().any(|glide| glide.frames_left > 0)
    }

    fn end_glides(&mut self) {
        for glide in &mut self.glides {
            glide.frames_left = 0;
        }
    }

    /// Takes the controls as they are now, with no glide to them.
    fn forget_glides(&mut self) {
        for (port, glide) in self.ports.iter().zip(&mut self.glides) {
            glide.last_value = port.value();
            glide.frames_left = 0;
        }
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
    let (mut effect, mut state) = node.new_effect(context.config())?;
    let handles = node.controls();
    let channels: ChannelMap = node.input_channels();
    let mut declaration = Ports::new();
    let signal = declaration.audio_input(channels);
    let side_chain = node
        .has_side_chain()
        .then(|| declaration.audio_input(channels));
    let mut list = DeclaredPorts {
        declaration: &mut declaration,
        ports: Vec::new(),
        glides: Vec::new(),
    };
    handles.list_ports(rate, &mut list);
    let DeclaredPorts {
        ports, mut glides, ..
    } = list;
    let output = declaration.audio_output(node.output_channels());

    let applied_values: Vec<f64> = ports.iter().map(|port| port.value()).collect();
    for (glide, &value) in glides.iter_mut().zip(&applied_values) {
        glide.last_value = value;
    }
    let mut controls = PreparedControls::<F, <N::Effect as AudioEffect<F>>::Controls> {
        values: handles.values(),
        places: handles.places(&mut 0),
        ports,
        glides,
        applied_values,
        glide_frames: GLIDE_TIME.to_samples_ceil(rate).get().max(1),
        frames_since_read: 0,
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
        if not_called != Samples::ZERO {
            controls.end_glides();
            // Silence, as far as this node knows: it had reported. Where the skipper does not skip
            // it, the state is moved on here.
            let _ = skipper.run(not_called, Input::Silent, |state| state.advance(not_called));
        }

        let (inputs, mut outputs) = io.audio();
        let is_driven = controls.is_driven(&inputs);
        let is_silent = inputs.is_silent(*signal)
            && side_chain.is_none_or(|port| inputs.is_silent(port))
            && !is_driven;

        // A node first called past frame 0 takes its controls at once; modulation moves them from
        // the next point of the grid on, as for a node that was there all along.
        if is_added {
            skipper.change(|state| {
                controls.forget_glides();
                if controls.read(None).has_changes {
                    effect.set_controls(state, &controls.values);
                }
                state.jump_to_target();
            });
        }

        let has_new_values = is_driven || controls.has_new_values();
        {
            let input = inputs.get(*signal);
            let mut output = outputs.get_mut(*output);
            // With nothing moving but what the app wrote, the block is read once. A gliding
            // control moves at every point of the grid from the first.
            let grid_inputs = if is_driven || controls.has_glide_to_run() {
                ControlInputs::Driven
            } else {
                ControlInputs::Silent
            };
            let block = |state: &mut E::State| {
                for cell in Grid::new(GRID_FRAMES).reads(first, frames, grid_inputs) {
                    if cell.on_grid {
                        let is_checked = !state.is_ramping();
                        let reading = controls.read(Some((&inputs, cell.range.start)));
                        if reading.has_changes {
                            effect.set_controls(state, &controls.values);
                            debug_assert!(
                                !(is_checked && !reading.has_other_changes && state.is_ramping()),
                                "the state ramps a control that says `glides`: it must say `ramped`"
                            );
                        }
                    }
                    controls.frames_since_read += cell.range.len();
                    effect.process(
                        state,
                        Stretch {
                            input: &input,
                            output: &mut output,
                            range: cell.range,
                            side_chain: *side_chain,
                            places: &controls.places,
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
