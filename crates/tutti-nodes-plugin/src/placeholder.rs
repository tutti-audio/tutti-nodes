use std::sync::Arc;

use tutti_buffers::{ChannelMap, Float, MaxBlock};
use tutti_graph_node::{AudioInput, AudioOutput, Declaration, FixedRate, Io, Processor};
use tutti_plugin::{Activation, Layout, ProcessMode, Setup};
use tutti_plugin_types::{Accepts, PortRole};
use tutti_units::{Latency, SampleRate, Samples, Tail};

use crate::params::{NewParameter, ParamCells, WriteRoute};
use crate::port_choice::PortConfigs;
use crate::saved::SavedPlugin;
use crate::shared_plugin::{ActivatedPlugin, SharedPlugin};

/// What a plugin that could not be loaded is made of: what a node is made to, from what was saved.
pub(crate) fn describe(saved: &SavedPlugin) -> ActivatedPlugin {
    let layout = saved.settings.layout.clone();
    // A layout that does not fit the ports is left for the ports' own.
    let layout = layout.filter(|layout| layout.check(&saved.ports).is_ok());
    let layout = layout.unwrap_or_else(|| Layout::default_for(&saved.ports));
    let activation = Activation::new(
        Latency::ZERO,
        Tail::Finite(Samples::ZERO),
        saved.ports.clone(),
        layout.clone(),
    )
    .expect("the layout was checked against the ports");
    let accepts = Accepts {
        event_inputs: vec![Default::default(); saved.ports.event_inputs.len()],
        ..Accepts::default()
    };
    // Nothing is rendered by a plugin with it: the node does not look.
    let max_block = MaxBlock::new(Samples::new(512)).expect("512 frames are a block");
    let setup = Setup::new(SampleRate::HZ_48000, max_block, layout);
    ActivatedPlugin {
        format: saved.id.format(),
        activation,
        accepts,
        setup: setup.with_mode(ProcessMode::Realtime),
        port_configs: PortConfigs {
            offered: Vec::new(),
            current: saved.settings.port_config,
        },
        is_converted: false,
        ports_and_latency_version: 0,
    }
}

/// The cells of the saved parameters, which the app reads and writes and no plugin hears.
pub(crate) fn cells(saved: &SavedPlugin) -> Arc<ParamCells> {
    let parameters = saved.parameters.iter().map(|parameter| NewParameter {
        id: parameter.id,
        name: parameter.name.clone(),
        value: parameter.value,
        write_route: WriteRoute::ByController,
        is_hidden: parameter.is_hidden,
    });
    Arc::new(ParamCells::from_parameters(parameters.collect()))
}

/// The audio of a main input goes to the main output, and every other output is silent.
struct PassThrough {
    audio: Option<(AudioInput, AudioOutput)>,
    audio_outputs: Box<[AudioOutput]>,
}

impl<F: Float> Processor<F> for PassThrough {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let passed = self.audio.map(|(_, output)| output);
        for &output in &self.audio_outputs {
            if Some(output) != passed {
                io.silence_audio_output(output);
            }
        }
        if let Some((input, output)) = self.audio {
            let (inputs, mut outputs) = io.audio();
            let from = inputs.get(input);
            let mut to = outputs.get_mut(output);
            let given = from.channels().count();
            for channel in 0..to.channels().count() {
                if channel < given {
                    to.plane_mut(channel).copy_from_slice(from.plane(channel));
                } else {
                    to.plane_mut(channel).fill(F::ZERO);
                }
            }
        }
    }
}

/// The node of a placeholder: the ports the plugin had, so that its wires stay.
pub(crate) fn prepare<F: Float, P>(
    shared: &SharedPlugin<P>,
    description: &ActivatedPlugin,
    control_inputs: usize,
) -> (Declaration, Box<dyn Processor<F>>) {
    let layout = description.activation.layout();
    let mut ports = Declaration::new();
    let audio_inputs: Vec<_> = layout
        .inputs()
        .iter()
        .flatten()
        .map(|&map| ports.audio_input(map))
        .collect();
    for _ in 0..control_inputs {
        ports.audio_input(ChannelMap::MONO);
    }
    let audio_outputs: Box<[_]> = layout
        .outputs()
        .iter()
        .flatten()
        .map(|&map| ports.audio_output(map))
        .collect();
    let plugin_ports = description.activation.ports();
    for _ in &plugin_ports.event_inputs {
        ports.event_input();
    }
    for _ in &plugin_ports.event_outputs {
        ports.event_output(FixedRate::new(1).expect("one is not zero"));
    }
    ports.set_continuity(shared.continuity);
    // An instrument with no main input makes no sound of its own here.
    let has_main_input = plugin_ports
        .audio_inputs
        .first()
        .is_some_and(|port| port.role == PortRole::Main)
        && layout.inputs().first().is_some_and(Option::is_some);
    let has_main_output = layout.outputs().first().is_some_and(Option::is_some);
    let audio = (has_main_input && has_main_output).then(|| (audio_inputs[0], audio_outputs[0]));
    let through = PassThrough {
        audio,
        audio_outputs,
    };
    (ports, Box::new(through))
}
