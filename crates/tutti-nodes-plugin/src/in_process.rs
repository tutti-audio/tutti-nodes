//! A plugin in the app's own process: loading it, what you ask of it, and what it asks of you.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use tutti_buffers::Float;
use tutti_param::ParamId;

use crate::params::Question;
use tutti_plugin::in_process::{self, Controller, Editor, Plugin, then_on_this_thread};
use tutti_plugin::{
    Deactivated, Error, ErrorKind, Failed, Host, Layout, MainThreadMarker, NoteName, PluginSource,
    PresetLocation, ProgramList, Setup, State, StatePurpose, TrackInfo,
};
use tutti_plugin_types::rgb::RGBA8;
use tutti_plugin_types::{
    Accepts, AutomationState, ControlMapping, ControlPage, MenuAction, MenuItem, ParamInfo,
    PortConfigId, Reply,
};
use tutti_units::{Losses, Normalized};

use crate::events::{NewerWrites, PluginEvent, push_bounded};
use crate::follow::{NoticeAction, ValueFollower};
use crate::hosting::InProcess;
use crate::losses::PluginLosses;
use crate::params::{Asked, ParamCells, WriteRoute};
use crate::plugin::{
    HostedConfig, HostedPlugin, Origin, PluginIdentity, PluginState, check_saved_id, named,
    no_origin_error, shared_placeholder, shared_plugin, skip_unsupported, write_route,
};
use crate::port_choice::{PortChange, PortChoice, PortConfigs};
use crate::processor::{ConversionBuffers, ConvertedProcessor, PluginProcessor};
use crate::saved::{PluginSettings, SavedPlugin};
use crate::shared_plugin::{Absence, ActivatedPlugin, SharedPlugin};

/// The processor of a plugin in your process.
pub(crate) type Processor<F> =
    PluginProcessor<in_process::Processor<F>, in_process::Processor<f32>>;

impl<F: Float> Processor<F> {
    fn accepts(&self) -> &Accepts {
        match self {
            Self::InGraphSamples(processor) => processor.accepts(),
            Self::Converted(converted) => converted.processor.accepts(),
        }
    }
}

fn close<F: Float>(controller: Controller, processor: Processor<F>) {
    // What a plugin says as it closes is nothing to anybody.
    match processor {
        PluginProcessor::InGraphSamples(processor) => drop(controller.close(processor)),
        PluginProcessor::Converted(converted) => drop(controller.close(converted.processor)),
    }
}

/// Both halves of a plugin that could not be deactivated, and why.
type DeactivateError<F> = (Box<(Controller, Processor<F>)>, Error);

/// Deactivates the plugin.
fn deactivate<F: Float>(
    controller: Controller,
    processor: Processor<F>,
) -> Result<Deactivated<Plugin>, DeactivateError<F>> {
    match processor {
        PluginProcessor::InGraphSamples(processor) => {
            controller.deactivate(processor).map_err(|failed| {
                let ((controller, processor), error) = failed.into_parts();
                let processor = PluginProcessor::InGraphSamples(processor);
                (Box::new((controller, processor)), error)
            })
        }
        PluginProcessor::Converted(converted) => {
            let ConvertedProcessor {
                processor,
                conversion_buffers,
            } = *converted;
            controller.deactivate(processor).map_err(|failed| {
                let ((controller, processor), error) = failed.into_parts();
                let converted = Box::new(ConvertedProcessor {
                    processor,
                    conversion_buffers,
                });
                (
                    Box::new((controller, PluginProcessor::Converted(converted))),
                    error,
                )
            })
        }
    }
}

/// Activates `plugin` in the samples `F`, or in `f32` if it takes no `F`.
fn activate<F: Float>(
    plugin: Plugin,
    setup: &Setup,
) -> Result<(Controller, Processor<F>), (Plugin, Error)> {
    let (plugin, refused) = match plugin.activate::<F>(setup.clone()) {
        Ok((controller, processor)) => {
            return Ok((controller, PluginProcessor::InGraphSamples(processor)));
        }
        Err(failed) => failed.into_parts(),
    };
    if refused.kind() != ErrorKind::Unsupported {
        return Err((plugin, refused));
    }
    match plugin.activate::<f32>(setup.clone()) {
        Ok((controller, processor)) => {
            let conversion_buffers =
                ConversionBuffers::new(setup, controller.activation().layout());
            let converted = Box::new(ConvertedProcessor {
                processor,
                conversion_buffers,
            });
            Ok((controller, PluginProcessor::Converted(converted)))
        }
        Err(failed) => Err(failed.into_parts()),
    }
}

/// What is kept of a plugin in your process, on its main thread.
struct LocalPlugin {
    /// `None` once the plugin is closed, or could not be activated again.
    controller: Option<Controller>,
    events: VecDeque<PluginEvent>,
    follower: ValueFollower,
    /// The stamp of the values that had gone to the plugin when it was last asked for notices.
    blocks_seen: u64,
    /// What is saved of a plugin that has ended: the state it was loaded with, last saved or last
    /// restored, and its bypass.
    last_known_state: Option<State>,
    is_bypassed: bool,
}

/// What a `HostedPlugin` in your process keeps beside what its nodes borrow.
pub struct InProcessData {
    local_plugin: Rc<RefCell<LocalPlugin>>,
    origin: Origin,
    /// The file it was loaded from, which an Audio Unit has none of.
    path: Option<PathBuf>,
}

impl std::fmt::Debug for InProcessData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InProcessData").finish_non_exhaustive()
    }
}

impl InProcessData {
    /// With no controller: every call that needs the plugin fails.
    pub(crate) fn placeholder() -> Self {
        let local = LocalPlugin {
            controller: None,
            events: VecDeque::new(),
            follower: ValueFollower::default(),
            blocks_seen: 0,
            last_known_state: None,
            is_bypassed: false,
        };
        Self {
            local_plugin: Rc::new(RefCell::new(local)),
            origin: None,
            path: None,
        }
    }

    pub(crate) fn close<F: Float>(&mut self, processor: Option<Processor<F>>) {
        if let Some(controller) = self.local_plugin.borrow_mut().controller.take() {
            match processor {
                Some(processor) => close(controller, processor),
                None => drop(controller),
            }
        }
    }
}

fn gone_error(call: &str) -> Error {
    Error::new(ErrorKind::Gone, format!("{call}: the plugin is closed"))
}

/// Sets the values of a saved state that had not reached the plugin: it takes them once active.
fn set_pending_values(controller: &mut Controller, state: Option<&State>) {
    for &(id, value) in state.iter().flat_map(|state| &state.pending) {
        // One the plugin no longer has is left out, as `restore` leaves it out.
        let _ = controller.set(id, value);
    }
}

/// A plugin that was just activated.
struct NewActivation<F: Float> {
    controller: Controller,
    processor: Processor<F>,
    setup: Setup,
    port_configs: PortConfigs,
}

/// Activates `plugin` with the ports of `choice`. On an error returns the plugin too.
fn activate_with_ports<F: Float>(
    mut plugin: Plugin,
    config: &HostedConfig,
    choice: &PortChoice,
) -> Result<NewActivation<F>, (Plugin, Error)> {
    if let Some(id) = choice.config
        && plugin.current_port_config().unwrap_or_default() != Some(id)
        && let Err(error) = plugin.select_port_config(id)
    {
        return Err((plugin, error));
    }
    let port_configs = PortConfigs {
        // A plugin that cannot say has none to choose from.
        offered: plugin.port_configs().unwrap_or_default(),
        current: plugin.current_port_config().unwrap_or_default(),
    };
    let ports = match plugin.ports() {
        Ok(ports) => ports,
        Err(error) => return Err((plugin, error)),
    };
    let layout = choice.layout.clone();
    let setup = config.setup(layout.unwrap_or_else(|| Layout::default_for(&ports)));
    let (controller, processor) = activate::<F>(plugin, &setup)?;
    Ok(NewActivation {
        controller,
        processor,
        setup,
        port_configs,
    })
}

/// Activates with `first_choice`, and if that fails with `second_choice`. Returns what it was
/// activated with, and why not with the first.
fn activate_or_fall_back<F: Float>(
    plugin: Plugin,
    config: &HostedConfig,
    first_choice: &PortChoice,
    second_choice: &PortChoice,
) -> Result<(NewActivation<F>, Option<Error>), Error> {
    match activate_with_ports(plugin, config, first_choice) {
        Ok(activated) => Ok((activated, None)),
        Err((plugin, error)) => match activate_with_ports(plugin, config, second_choice) {
            Ok(activated) => Ok((activated, Some(error))),
            Err(_) => Err(error),
        },
    }
}

fn describe<F: Float>(activated: &NewActivation<F>) -> ActivatedPlugin {
    ActivatedPlugin {
        format: activated.controller.plugin_id().format(),
        activation: activated.controller.activation().clone(),
        accepts: activated.processor.accepts().clone(),
        setup: activated.setup.clone(),
        port_configs: activated.port_configs.clone(),
        is_converted: matches!(activated.processor, PluginProcessor::Converted(_)),
        ports_and_latency_version: 0,
    }
}

/// The cells of the parameters of an active plugin.
fn parameter_cells<F: Float>(
    controller: &mut Controller,
    processor: &Processor<F>,
    infos: &[Result<ParamInfo, Error>],
) -> ParamCells {
    let writable = controller.check_writable();
    let accepts = processor.accepts();
    let parameters = infos.iter().filter_map(|info| {
        let info = info.as_ref().ok()?;
        let id = info.id();
        let value = controller.value(id).ok()?;
        let is_set = writable.iter().any(|(of, why)| *of == id && why.is_ok());
        let is_pushed = accepts.check_automation(id).is_ok();
        Some((info, value, write_route(is_pushed, is_set)))
    });
    ParamCells::new(parameters.collect())
}

fn build_hosted<F: Float>(
    plugin: Plugin,
    origin: Origin,
    config: HostedConfig,
    saved: Option<&SavedPlugin>,
) -> Result<HostedPlugin<F, InProcess>, Failed<Plugin>> {
    let source = plugin.source().clone();
    activate_hosted(plugin, origin, config, saved).map_err(|failed| named(failed, &source))
}

/// What [`build_hosted`] does, with errors that do not name the plugin yet.
fn activate_hosted<F: Float>(
    mut plugin: Plugin,
    origin: Origin,
    config: HostedConfig,
    saved: Option<&SavedPlugin>,
) -> Result<HostedPlugin<F, InProcess>, Failed<Plugin>> {
    let path = plugin.source().path().map(Path::to_owned);
    if let Some(saved) = saved
        && let Err(error) = check_saved_id(saved, &plugin.plugin_id(), "load")
    {
        return Err(Failed::new(plugin, error));
    }
    let state = saved.and_then(|saved| saved.state.clone());
    if let Some(state) = &state
        && let Err(error) = plugin.restore(state, StatePurpose::Project)
    {
        return Err(Failed::new(plugin, error));
    }
    let infos = match plugin.params() {
        Ok(infos) => infos,
        Err(error) => return Err(Failed::new(plugin, error)),
    };
    let plugin_identity = PluginIdentity {
        plugin_id: plugin.plugin_id(),
        name: plugin.name().to_owned(),
        vendor: plugin.vendor().map(str::to_owned),
        version: plugin.version().map(str::to_owned),
    };
    let activated = activate_with_ports::<F>(plugin, &config, &config.port_choice());
    let mut activated = activated.map_err(|(plugin, error)| Failed::new(plugin, error))?;
    set_pending_values(&mut activated.controller, state.as_ref());
    if let Some(saved) = saved {
        for (id, value) in saved.values_over_state() {
            // One the plugin no longer has is left out.
            let _ = activated.controller.set(id, value);
        }
        // After the values: that of its bypass parameter may be from before it was bypassed.
        if let Some(is_bypassed) = saved.is_bypassed
            && (is_bypassed || activated.controller.bypass_param().is_some())
        {
            // It is loaded either way.
            let _ = activated.controller.set_bypass(is_bypassed);
        }
    }
    let cells = parameter_cells(&mut activated.controller, &activated.processor, &infos);
    let cells = Arc::new(cells);
    let description = describe(&activated);
    let NewActivation {
        controller,
        processor,
        ..
    } = activated;
    let losses = PluginLosses::new();
    let shared = shared_plugin(
        processor,
        &config,
        description,
        plugin_identity,
        cells,
        losses,
    );
    shared.cells.set_bypass_param(controller.bypass_param());
    let local = LocalPlugin {
        controller: Some(controller),
        events: VecDeque::new(),
        follower: ValueFollower::default(),
        blocks_seen: 0,
        last_known_state: state,
        is_bypassed: saved.is_some_and(|saved| saved.is_bypassed == Some(true)),
    };
    let hosting_data = InProcessData {
        local_plugin: Rc::new(RefCell::new(local)),
        origin,
        path,
    };
    Ok(HostedPlugin {
        shared,
        config,
        hosting_data,
    })
}

/// The value the plugin has of each parameter.
/// What [`save`](HostedPlugin::save) returns for a plugin that is not a placeholder.
fn save_from<F: Float>(
    shared: &SharedPlugin<Processor<F>>,
    local: &mut LocalPlugin,
    path: Option<PathBuf>,
) -> Result<SavedPlugin, Error> {
    local.set_written_values(shared, true);
    let bypass_written = shared.cells.bypass_on_its_way();
    let saved = SavedPlugin {
        path,
        ..shared.saved_without_state()
    };
    let LocalPlugin {
        controller,
        last_known_state,
        is_bypassed,
        ..
    } = local;
    match controller.as_mut() {
        Some(controller) => controller.save(StatePurpose::Project).map(|state| {
            // A plugin that cannot say is not bypassed.
            // What a block still has of the bypass, the plugin does not say yet.
            *is_bypassed =
                bypass_written.unwrap_or_else(|| controller.is_bypassed().unwrap_or(false));
            *last_known_state = Some(state.clone());
            SavedPlugin {
                state: Some(state),
                is_bypassed: Some(*is_bypassed),
                ..saved
            }
        }),
        // It could not be activated again: what is known of it is still to be kept.
        None if shared.ended().is_some() => Ok(SavedPlugin {
            state: last_known_state.clone(),
            is_bypassed: Some(*is_bypassed),
            has_current_state: false,
            ..saved
        }),
        None => Err(gone_error("save")),
    }
}

fn read_all_values<F: Float>(
    shared: &SharedPlugin<Processor<F>>,
    controller: &mut Controller,
) -> Vec<(ParamId, Normalized)> {
    let parameters = shared.cells.parameters.iter();
    parameters
        .filter_map(|parameter| Some((parameter.id, controller.value(parameter.id).ok()?)))
        .collect()
}

impl LocalPlugin {
    fn push<F: Float>(&mut self, shared: &SharedPlugin<Processor<F>>, event: PluginEvent) {
        if push_bounded(&mut self.events, event) {
            shared.counters.events.add(Losses::lost(1));
        }
    }

    /// Reads every value of the plugin into the cells. `asked` is from before its notices were
    /// taken: a VST 3 plugin learns then what its blocks changed.
    fn read_values_into_cells<F: Float>(
        &mut self,
        shared: &SharedPlugin<Processor<F>>,
        asked: &Asked,
    ) {
        let Some(controller) = self.controller.as_mut() else {
            return;
        };
        let values = read_all_values(shared, controller);
        let newer_writes = self.follower.follow_values(shared, &values, asked);
        self.push(shared, PluginEvent::ValuesRead { newer_writes });
    }

    /// Gives the controller what a plugin is to have before something else changes its values,
    /// which is newer.
    fn give_before_change<F: Float>(&mut self, shared: &SharedPlugin<Processor<F>>) {
        self.set_written_values(shared, true);
    }

    /// Sets on the controller the written values the plugin's blocks do not take: those of
    /// parameters that take no automation, and with `is_at_rest`, for while no block runs, every
    /// one. Those wait for the next block, and a state saved meanwhile has them.
    fn set_written_values<F: Float>(
        &mut self,
        shared: &SharedPlugin<Processor<F>>,
        is_at_rest: bool,
    ) {
        let cells = &shared.cells;
        if shared.is_restoring.load(Ordering::Acquire) {
            return;
        }
        if is_at_rest {
            cells.give_all_again();
        }
        if !cells.has_writes() {
            return;
        }
        let Some(controller) = self.controller.as_mut() else {
            return;
        };
        // Set alone, a value of one of these would take the signal's place. Its node gives it.
        let driven = if is_at_rest {
            shared.cells_under_control_inputs()
        } else {
            Box::default()
        };
        cells.writes.lock().drain(|index, value| {
            let parameter = &cells.parameters[index];
            match parameter.write_route {
                _ if driven.contains(&index) => return false,
                WriteRoute::IntoBlock if !is_at_rest => return false,
                WriteRoute::NotTaken => return true,
                WriteRoute::IntoBlock | WriteRoute::ByController => {}
            }
            // It fails only if the plugin takes none after all.
            let _ = controller.set(parameter.id, Normalized::clamped(value));
            true
        });
    }

    /// Deactivates the plugin and activates it again, for `change`.
    fn restart<F: Float>(
        &mut self,
        shared: &SharedPlugin<Processor<F>>,
        config: &HostedConfig,
        change: PortChange,
    ) -> Result<(), Error> {
        let Some(controller) = self.controller.take() else {
            return Err(gone_error("restart"));
        };
        let processor = shared
            .lent_plugin
            .lock()
            .take_processor(Absence::Restarting);
        let Some(processor) = processor else {
            self.controller = Some(controller);
            return Err(gone_error("restart"));
        };
        let deactivated = match deactivate(controller, processor) {
            Ok(deactivated) => deactivated,
            Err((kept, error)) => {
                let (controller, processor) = *kept;
                self.controller = Some(controller);
                shared.lent_plugin.lock().processor = Some(processor);
                return Err(error);
            }
        };
        let before = shared.port_choice.lock().clone();
        let current = shared.description.lock().port_configs.current;
        let first_choice = change.choice_to_try(&before);
        let second_choice = change.choice_if_refused(&before, current);
        let activated =
            activate_or_fall_back::<F>(deactivated.plugin, config, &first_choice, &second_choice);
        let (mut activated, refused) = match activated {
            Ok(activated) => activated,
            Err(error) => {
                shared.end(error.kind(), error.to_string());
                return Err(error);
            }
        };
        for (id, value) in deactivated.pending {
            // One the plugin no longer has is left out.
            let _ = activated.controller.set(id, value);
        }
        if refused.is_none() {
            *shared.port_choice.lock() = change.choice_once_changed(before);
        }
        self.install(shared, config, activated, false);
        let asked = shared.cells.ask(Question::Read);
        self.read_values_into_cells(shared, &asked);
        refused.map_or(Ok(()), Err)
    }

    /// Gives the nodes the processor of a new activation, and keeps its controller.
    fn install<F: Float>(
        &mut self,
        shared: &SharedPlugin<Processor<F>>,
        config: &HostedConfig,
        activated: NewActivation<F>,
        is_bypassed: bool,
    ) {
        let description = describe(&activated);
        let processor = activated.processor;
        let controller = activated.controller;
        shared.cells.set_bypass_param(controller.bypass_param());
        self.controller = Some(controller);
        self.set_written_values(shared, true);
        // One with a bypass parameter was given it with its value. After the others, as that of
        // the parameter may be from before it was bypassed. A plugin that cannot be bypassed
        // plays.
        if is_bypassed
            && let Some(controller) = self.controller.as_mut()
            && controller.bypass_param().is_none()
        {
            let _ = controller.set_bypass(true);
        }
        // It is dropped here where the plugin was, and its halves with it.
        if let Ok(event) = shared.install_processor(processor, config, description) {
            self.push(shared, event);
        }
    }
}

impl<F: Float> HostedPlugin<F, InProcess> {
    /// Creates a plugin that stands in for one that could not be loaded, as
    /// [that of a server](HostedPlugin::<F>::placeholder) does.
    #[must_use]
    pub fn placeholder_in_process(saved: SavedPlugin) -> Self {
        let shared = shared_placeholder(saved);
        let config = HostedConfig::new(&tutti_graph_node::RenderConfig::default());
        let hosting_data = InProcessData::placeholder();
        Self {
            shared,
            config,
            hosting_data,
        }
    }

    /// Loads the plugin `source` names into your own process, ready to play. Call
    /// [`try_next_event`](Self::try_next_event) now and then from here on. To load one of your
    /// project, use [`load_saved_in_process`](Self::load_saved_in_process).
    ///
    /// The reply is answered on this thread, the main thread: look at it with
    /// [`try_wait`](Reply::try_wait) from your run loop, or await it there.
    ///
    /// # Errors
    ///
    /// Those of loading and activating a plugin.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_nodes_plugin::{HostedConfig, HostedPlugin, InProcess, PluginSettings};
    /// use tutti_nodes_plugin::tutti_graph_node::RenderConfig;
    /// use tutti_nodes_plugin::tutti_plugin::{Host, MainThreadMarker};
    ///
    /// fn load() -> Result<(), Box<dyn std::error::Error>> {
    ///     let main = MainThreadMarker::new().ok_or("not on the main thread")?;
    ///     let config = HostedConfig::new(&RenderConfig::default());
    ///     let host = Host::new("my app", "1.0");
    ///     let reply = HostedPlugin::<f32, InProcess>::load_in_process(
    ///         "Synth.clap",
    ///         &host,
    ///         config,
    ///         PluginSettings::new(),
    ///         main,
    ///     );
    ///     let mut plugin = reply.wait()?;
    ///     while let Some(event) = plugin.try_next_event() {
    ///         println!("{event:?}");
    ///     }
    ///     Ok(())
    /// }
    /// ```
    pub fn load_in_process(
        source: impl Into<PluginSource>,
        host: &Host,
        mut config: HostedConfig,
        settings: PluginSettings,
        main: MainThreadMarker,
    ) -> Reply<Self> {
        config.settings = settings;
        let source = source.into();
        let loading = Plugin::load(source.clone(), host, main);
        let origin = Some((source, host.clone()));
        then_on_this_thread(loading, move |plugin| {
            Ok(build_hosted(plugin?, origin, config, None)?)
        })
    }

    /// Loads a plugin as it was [saved](Self::save) into your own process, with its path or id,
    /// its settings, its state and its bypass, as
    /// [`load_saved`](HostedPlugin::<F>::load_saved) does in a server.
    ///
    /// # Errors
    ///
    /// Those of [`load_in_process`](Self::load_in_process), and those of restoring the state.
    pub fn load_saved_in_process(
        saved: &SavedPlugin,
        host: &Host,
        mut config: HostedConfig,
        main: MainThreadMarker,
    ) -> Reply<Self> {
        config.settings = saved.settings.clone();
        let source = saved.source();
        let loading = Plugin::load(source.clone(), host, main);
        let origin = Some((source, host.clone()));
        let saved = saved.clone();
        then_on_this_thread(loading, move |plugin| {
            Ok(build_hosted(plugin?, origin, config, Some(&saved))?)
        })
    }

    /// Takes a plugin you loaded in your own process yourself, activates it and goes on as
    /// [`load_in_process`](Self::load_in_process) does, which is [`Plugin::load`] followed by
    /// this. The reply is answered when it returns.
    ///
    /// Use it when something has to be done to the plugin before it is activated, such as binding
    /// it to an [ARA](crate#ara) document. What you did to it stays with it, also when it is
    /// activated again because the plugin asked or its ports changed.
    ///
    /// The crate does not know how you loaded the plugin, so [`reload`](Self::reload) answers
    /// with an error: load another, set it up, and call this again. [`save`](Self::save) and
    /// [`restore`](Self::restore) are about the plugin's own state, which does not hold an ARA
    /// document.
    ///
    /// What [`save`](Self::save) returns has the file it was loaded from, as
    /// [`Plugin::source`] says it, so to bring one of your project back, load its
    /// [source](SavedPlugin::source) yourself, set it up, pass it here with the saved
    /// [settings](SavedPlugin::settings), and [`restore`](Self::restore) what was saved before
    /// you make a node.
    ///
    /// # Errors
    ///
    /// Those of activating a plugin. The error hands back
    /// the plugin, to set right what failed and call this again with what you had set up still in
    /// place: [`into_inner`](Failed::into_inner). It holds `None` only where no answer came,
    /// which a reply that is answered when it returns never does.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_nodes_plugin::{HostedConfig, HostedPlugin, InProcess, PluginSettings};
    /// use tutti_nodes_plugin::tutti_graph_node::RenderConfig;
    /// use tutti_nodes_plugin::tutti_plugin::{Host, MainThreadMarker, in_process};
    ///
    /// fn load() -> Result<(), Box<dyn std::error::Error>> {
    ///     let main = MainThreadMarker::new().ok_or("not on the main thread")?;
    ///     let host = Host::new("my app", "1.0");
    ///     let loaded = in_process::Plugin::load("Synth.clap", &host, main).wait()?;
    ///     // The plugin is not active yet: set it up.
    ///     let config = HostedConfig::new(&RenderConfig::default());
    ///     let settings = PluginSettings::new();
    ///     let plugin =
    ///         HostedPlugin::<f32, InProcess>::from_plugin_in_process(loaded, config, settings)
    ///             .wait()?;
    ///     Ok(())
    /// }
    /// ```
    pub fn from_plugin_in_process(
        plugin: Plugin,
        mut config: HostedConfig,
        settings: PluginSettings,
    ) -> Reply<Self, Failed<Option<Plugin>>> {
        config.settings = settings;
        let built = build_hosted(plugin, None, config, None);
        Reply::ready(built.map_err(|failed| failed.map(Some)))
    }

    /// Does what the plugin asked for and what it could not do by itself, and returns the next
    /// thing that happened. It never waits. Call it until it returns `None`, many times a second:
    /// for a plugin in your process nothing else does these.
    pub fn try_next_event(&mut self) -> Option<PluginEvent> {
        let shared = Arc::clone(&self.shared);
        let mut local = self.hosting_data.local_plugin.borrow_mut();
        for key in shared.silenced.take() {
            local.push(&shared, PluginEvent::NodeSilenced { key });
        }
        if let Some(event) = local.events.pop_front() {
            return Some(event);
        }
        // Asked before the notices are taken: a VST 3 plugin learns then what its blocks changed.
        let blocks = shared.blocks_run.load(Ordering::Acquire);
        let now = (shared.cells.writes.lock().stamp(), blocks);
        let (asked_after_change, asked) = (
            shared.cells.ask(Question::Change),
            shared.cells.ask(Question::Read),
        );
        let notices = local.controller.as_mut().map(Controller::take_notices);
        for notice in notices.into_iter().flatten() {
            let (event, action) = ValueFollower::take_notice(&shared, notice);
            if let Some(event) = event {
                local.push(&shared, event);
            }
            match action {
                NoticeAction::FollowEdit(id, value) => {
                    local.follower.follow_edit(&shared, id, value);
                }
                NoticeAction::Restart => {
                    let restarted = local.restart(&shared, &self.config, PortChange::Unchanged);
                    if let Err(error) = restarted {
                        local.push(&shared, PluginEvent::Failed(error));
                    }
                }
                NoticeAction::ReadValues => {
                    local.read_values_into_cells(&shared, &asked_after_change);
                }
                NoticeAction::Nothing => {}
            }
        }
        let values_to_read: Vec<usize> = local.follower.values_to_read.iter().copied().collect();
        if local.follower.is_read_due(now) {
            for index in values_to_read {
                let id = shared.cells.parameters[index].id;
                let value = local.controller.as_mut().and_then(|c| c.value(id).ok());
                if let Some(value) = value {
                    local.follower.follow_value(&shared, id, value, &asked);
                }
            }
        }
        let is_at_rest = std::mem::replace(&mut local.blocks_seen, blocks) == blocks;
        let is_waiting = shared.cells.has_writes() || shared.is_node_woken.load(Ordering::Acquire);
        if is_waiting {
            local.set_written_values(&shared, is_at_rest);
        }
        local.events.pop_front()
    }

    /// Returns everything to keep of the plugin in a project, as
    /// [that of a server](HostedPlugin::<F>::save) does, and the reply is answered when it
    /// returns. A plugin that could not be activated again is saved with what was last known of
    /// it.
    pub fn save(&self) -> Reply<SavedPlugin> {
        if let Some(saved) = &self.shared.placeholder {
            return Reply::ready(Ok(SavedPlugin::clone(saved)));
        }
        let mut local = self.hosting_data.local_plugin.borrow_mut();
        let path = self.hosting_data.path.clone();
        Reply::ready(save_from(&self.shared, &mut local, path))
    }

    /// Gives the plugin what was saved from it: its ports, its state and its bypass. The values
    /// you set before are replaced. The reply is answered when it returns, and names no parameter
    /// then.
    ///
    /// The groups and the bend range of the [settings](SavedPlugin::settings) stay as the plugin
    /// was loaded with.
    ///
    /// The call returns when the plugin has loaded the state, and its nodes are silent until then.
    /// What the plugin changes by itself while it loads reaches its sound at your next
    /// [`try_next_event`](Self::try_next_event). A block gives the plugin at most
    /// [`param_changes`](crate::tutti_plugin::Capacity::param_changes) values, 2048 unless you
    /// set another number: with more than that to give, the rest follow in later blocks.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidInput`] for what was saved from another plugin, and those of changing
    /// the ports and of restoring a state.
    pub fn restore(&self, saved: &SavedPlugin) -> Reply<NewerWrites> {
        if self.shared.placeholder.is_some() {
            return Reply::ready(Err(gone_error("restore")));
        }
        if let Err(error) = check_saved_id(saved, &self.shared.plugin_id, "restore") {
            return Reply::ready(Err(error));
        }
        Reply::ready(self.restore_saved(saved))
    }

    /// However it fails, part of the state may have been taken and the writes before the call
    /// forgotten: every value is written.
    fn restore_saved(&self, saved: &SavedPlugin) -> Result<NewerWrites, Error> {
        let mut held = None;
        let restored = self.restore_steps(saved, &mut held);
        if restored.is_err() {
            let cells = &self.shared.cells;
            cells.give_every_value_again(&mut cells.writes.lock());
        }
        match held {
            Some(processor) => self.return_processor_to_nodes(processor),
            None => self.shared.wake_node_and_work(),
        }
        restored
    }

    fn restore_steps(
        &self,
        saved: &SavedPlugin,
        held: &mut Option<Processor<F>>,
    ) -> Result<NewerWrites, Error> {
        let before = self.shared.description.lock().clone();
        let settings = &saved.settings;
        let config = settings.port_config;
        let config = config.filter(|&id| before.port_configs.current != Some(id));
        let layout = settings.layout.clone();
        let layout = layout.filter(|layout| before.activation.layout() != layout);
        if config.is_some() || layout.is_some() {
            self.change_ports(PortChange::Saved {
                config: settings.port_config,
                layout: settings.layout.clone(),
            })
            .wait()?;
        }
        // No node plays it until it has the state and what goes over it.
        *held = self
            .shared
            .lent_plugin
            .lock()
            .take_processor(Absence::Restoring);
        self.restore_without_nodes(saved)
    }

    /// Gives the plugin the state, the bypass and the values of `saved`, while no node has it.
    fn restore_without_nodes(&self, saved: &SavedPlugin) -> Result<NewerWrites, Error> {
        let newer_writes = match &saved.state {
            Some(state) => self.restore_state(state)?,
            None => NewerWrites::default(),
        };
        for (id, value) in saved.values_over_state() {
            if let Some(index) = self.shared.cells.find_index(id) {
                self.shared.cells.cell(index).store(value);
            }
        }
        // After every value: that of its bypass parameter may be from before it was bypassed.
        if let Some(is_bypassed) = saved.is_bypassed {
            let mut local = self.hosting_data.local_plugin.borrow_mut();
            if !self.shared.cells.write_bypass(is_bypassed) {
                let controller = local.controller.as_mut();
                let bypassed = controller
                    .ok_or_else(|| gone_error("restore"))?
                    .set_bypass(is_bypassed);
                skip_unsupported(bypassed)?;
            }
            local.is_bypassed = is_bypassed;
        }
        Ok(newer_writes)
    }

    /// Returns to the nodes the processor taken from them for a restore, once the plugin has every
    /// value the app holds.
    fn return_processor_to_nodes(&self, processor: Processor<F>) {
        let mut local = self.hosting_data.local_plugin.borrow_mut();
        local.set_written_values(&self.shared, true);
        self.shared.lent_plugin.lock().processor = Some(processor);
        self.shared.wake_node_and_work();
    }

    fn restore_state(&self, state: &State) -> Result<NewerWrites, Error> {
        let shared = &self.shared;
        let mut local = self.hosting_data.local_plugin.borrow_mut();
        let local = &mut *local;
        let Some(controller) = local.controller.as_mut() else {
            return Err(gone_error("restore"));
        };
        // No block gives a written value while the plugin takes the state.
        shared.is_restoring.store(true, Ordering::Release);
        shared.cells.writes.lock().forget_writes();
        shared.cells.forget_blocks();
        if let Err(error) = controller.restore(state, StatePurpose::Project) {
            shared.is_restoring.store(false, Ordering::Release);
            return Err(error);
        }
        let asked = shared.cells.ask(Question::Restore);
        let values = read_all_values(shared, controller);
        let newer_writes = local.follower.follow_values(shared, &values, &asked);
        local.last_known_state = Some(state.clone());
        shared.is_restoring.store(false, Ordering::Release);
        shared.plugin_change_count.fetch_add(1, Ordering::AcqRel);
        shared.wake_node_and_work();
        Ok(newer_writes)
    }

    /// Loads the plugin again, with the state it has. Use it after
    /// [`PluginEvent::NeedsReload`].
    ///
    /// The plugin's nodes play on, unless it comes back with another latency or other ports.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Unsupported`] for a plugin [you handed over](Self::from_plugin_in_process),
    /// and those of saving, loading and activating a plugin.
    pub fn reload(&mut self, main: MainThreadMarker) -> Reply<()> {
        if self.shared.placeholder.is_some() {
            return Reply::ready(Err(gone_error("reload")));
        }
        let Some((source, host)) = &self.hosting_data.origin else {
            return Reply::ready(Err(no_origin_error("reload")));
        };
        let loading = Plugin::load(source.clone(), host, main);
        let (shared, local) = (
            Arc::clone(&self.shared),
            Rc::clone(&self.hosting_data.local_plugin),
        );
        let path = self.hosting_data.path.clone();
        let config = self.config.clone();
        then_on_this_thread(loading, move |loaded| {
            if shared.is_closed.load(Ordering::Acquire) {
                return Err(gone_error("reload"));
            }
            // Saved now, and not when the reload was asked for: it has what was restored
            // meanwhile. The old instance takes what is written until the new one is there.
            let since = shared.cells.writes.lock().stamp();
            let saved = save_from(&shared, &mut local.borrow_mut(), path)?;
            let state = saved.state.clone();
            let mut plugin = loaded?;
            let source = plugin.source().clone();
            if let Some(state) = &state {
                let restored = plugin.restore(state, StatePurpose::Project);
                restored.map_err(|error| error.with_plugin(&source))?;
            }
            let choice = shared.port_choice.lock().clone();
            let default = PortChoice::default();
            let (mut activated, _) = activate_or_fall_back::<F>(plugin, &config, &choice, &default)
                .map_err(|error| error.with_plugin(&source))?;
            set_pending_values(&mut activated.controller, state.as_ref());
            let mut local = local.borrow_mut();
            if shared.is_closed.load(Ordering::Acquire) {
                return Err(gone_error("reload"));
            }
            let mut lent = shared.lent_plugin.lock();
            let old_processor = lent.take_processor(Absence::Restarting);
            drop(lent);
            if let (Some(old), Some(processor)) = (local.controller.take(), old_processor) {
                close(old, processor);
            }
            shared.cells.write_over_state(&saved, since, || false);
            local.follower.read_again(shared.cells.len());
            let is_bypassed = saved.is_bypassed == Some(true);
            local.install(&shared, &config, activated, is_bypassed);
            Ok(())
        })
    }

    fn change_ports(&self, change: PortChange) -> Reply<()> {
        let mut local = self.hosting_data.local_plugin.borrow_mut();
        Reply::ready(local.restart(&self.shared, &self.config, change))
    }

    /// Selects one of the plugin's [port configurations](Self::port_configs). The plugin is
    /// deactivated and activated again, with the default channels of the new ports.
    ///
    /// Its nodes are silent meanwhile. If the ports are then others, the nodes stay silent and
    /// [`PluginEvent::NeedsNewNode`] says so: make a new node and wire it.
    ///
    /// On an error the plugin is active as before.
    pub fn select_port_config(&self, id: PortConfigId) -> Reply<()> {
        self.change_ports(PortChange::Select(id))
    }

    /// Changes which audio ports are on and their channels, such as to switch a sidechain on.
    /// Make `layout` from the one in [`activation`](Self::activation). The plugin is deactivated
    /// and activated again, and the layout is kept from then on.
    ///
    /// Its nodes are silent meanwhile. If the ports are then others, the nodes stay silent and
    /// [`PluginEvent::NeedsNewNode`] says so: make a new node and wire it.
    ///
    /// On an error the plugin is active as before.
    pub fn set_layout(&self, layout: Layout) -> Reply<()> {
        self.change_ports(PortChange::Layout(layout))
    }

    /// Returns, for each parameter, whether a value can be written to it, and why not.
    #[must_use]
    pub fn check_writable(&self) -> Vec<(ParamId, Result<(), Error>)> {
        let mut local = self.hosting_data.local_plugin.borrow_mut();
        local
            .controller
            .as_mut()
            .map_or_else(Vec::new, Controller::check_writable)
    }

    /// Returns the parameter that bypasses the plugin, if it has one.
    #[must_use]
    pub fn bypass_param(&self) -> Option<ParamId> {
        let local = self.hosting_data.local_plugin.borrow();
        local.controller.as_ref().and_then(Controller::bypass_param)
    }

    /// Returns the value in the plugin's own unit that `value` stands for.
    pub fn to_plain(&self, id: ParamId, value: Normalized) -> Reply<f64> {
        self.ask_controller("to_plain", |c| c.to_plain(id, value))
    }

    /// Returns what value `plain`, in the plugin's own unit, stands for.
    pub fn to_normalized(&self, id: ParamId, plain: f64) -> Reply<Normalized> {
        self.ask_controller("to_normalized", |c| c.to_normalized(id, plain))
    }

    /// Returns the pages of controls the plugin suggests for a hardware controller.
    pub fn control_pages(&self) -> Reply<Vec<ControlPage>> {
        self.ask_controller("control_pages", Controller::control_pages)
    }

    /// Returns the entries the plugin adds to a context menu, for `param` or for no parameter.
    pub fn menu_items(&self, param: Option<ParamId>) -> Reply<Vec<MenuItem>> {
        self.ask_controller("menu_items", |c| c.menu_items(param))
    }

    /// Tells the plugin your user chose one of its menu entries.
    pub fn run_menu_item(&self, action: MenuAction) -> Reply<()> {
        self.ask_change("run_menu_item", |c| c.run_menu_item(action))
    }

    /// Tells the plugin's editor how a parameter is automated, to show it on its control.
    pub fn show_automation(
        &self,
        id: ParamId,
        state: AutomationState,
        color: Option<RGBA8>,
    ) -> Reply<()> {
        self.ask_controller("show_automation", |c| c.show_automation(id, state, color))
    }

    /// Tells the plugin's editor which hardware control a parameter is mapped to, or that it is
    /// mapped to none.
    pub fn show_mapping(&self, id: ParamId, mapping: Option<&ControlMapping>) -> Reply<()> {
        self.ask_controller("show_mapping", |c| c.show_mapping(id, mapping))
    }

    /// Returns the plugin's editor, its window, or `None` if it has none, or while it reloads.
    #[must_use]
    pub fn editor(&mut self) -> Option<Editor<'_>> {
        Rc::get_mut(&mut self.hosting_data.local_plugin)?
            .get_mut()
            .controller
            .as_mut()?
            .editor()
    }

    fn ask_controller<T>(
        &self,
        call: &str,
        ask: impl FnOnce(&mut Controller) -> Result<T, Error>,
    ) -> Reply<T> {
        let mut local = self.hosting_data.local_plugin.borrow_mut();
        Reply::ready(match local.controller.as_mut() {
            Some(controller) => ask(controller),
            None => Err(gone_error(call)),
        })
    }

    /// As [`ask_controller`](Self::ask_controller), for a call that may change the plugin's
    /// values: it gets the app's, which are older, before it.
    fn ask_change<T>(
        &self,
        call: &str,
        ask: impl FnOnce(&mut Controller) -> Result<T, Error>,
    ) -> Reply<T> {
        let mut local = self.hosting_data.local_plugin.borrow_mut();
        local.give_before_change(&self.shared);
        drop(local);
        self.ask_controller(call, ask)
    }

    /// Returns the plugin's parameters: their ranges, units and flags.
    pub fn params(&self) -> Reply<Vec<Result<ParamInfo, Error>>> {
        self.ask_controller("params", Controller::params)
    }

    /// Returns the text the plugin shows for a value, such as `-6.0 dB`.
    pub fn value_to_text(&self, id: ParamId, value: Normalized) -> Reply<String> {
        self.ask_controller("value_to_text", |c| c.value_to_text(id, value))
    }

    /// Returns what value a text such as `-6.0 dB` stands for.
    pub fn text_to_value(&self, id: ParamId, text: &str) -> Reply<Normalized> {
        self.ask_controller("text_to_value", |c| c.text_to_value(id, text))
    }

    /// Returns the presets the plugin itself has.
    pub fn programs(&self) -> Reply<Vec<ProgramList>> {
        self.ask_controller("programs", Controller::programs)
    }

    /// Loads a preset. Its values come into the parameters as you call
    /// [`try_next_event`](Self::try_next_event).
    pub fn load_preset(&self, location: impl Into<PresetLocation>, key: Option<&str>) -> Reply<()> {
        self.ask_change("load_preset", |c| c.load_preset(location, key))
    }

    /// Returns the names the plugin gives notes, such as those of its drums.
    pub fn note_names(&self) -> Reply<Vec<NoteName>> {
        self.ask_controller("note_names", Controller::note_names)
    }

    /// Returns whether the plugin plays or has ended. It restarts only within your own calls, so
    /// this never says [`PluginState::Restarting`].
    #[must_use]
    pub fn state(&self) -> PluginState {
        if self.shared.placeholder.is_some() {
            return PluginState::Placeholder;
        }
        match self.shared.ended() {
            Some(error) => PluginState::Ended(error),
            None => PluginState::Running,
        }
    }

    /// Has the plugin pass its input to its output without processing it, or ends that.
    pub fn set_bypass(&self, bypass: bool) -> Reply<()> {
        let mut local = self.hosting_data.local_plugin.borrow_mut();
        local.is_bypassed = bypass;
        if local.controller.is_some() && self.shared.cells.write_bypass(bypass) {
            self.shared.wake_node_and_work();
            return Reply::ready(Ok(()));
        }
        drop(local);
        self.ask_controller("set_bypass", |c| c.set_bypass(bypass))
    }

    /// Returns whether the plugin is bypassed.
    pub fn is_bypassed(&self) -> Reply<bool> {
        // Not asked of the plugin: a VST 3 plugin learns what a block changed only as its
        // notices are taken.
        if self.shared.ended().is_none()
            && let Some(is_bypassed) = self.shared.cells.bypass_value()
        {
            return Reply::ready(Ok(is_bypassed));
        }
        self.ask_controller("is_bypassed", Controller::is_bypassed)
    }

    /// Tells the plugin the name, colour and place of its track.
    pub fn set_track(&self, track: &TrackInfo) -> Reply<()> {
        self.ask_change("set_track", |c| c.set_track(track))
    }
}
