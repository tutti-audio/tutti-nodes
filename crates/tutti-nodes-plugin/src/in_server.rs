//! A plugin in a server: loading it, what you ask of it, and the work done for it.

use std::collections::VecDeque;
use std::future::{Future, poll_fn};
use std::path::{Path, PathBuf};
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::task::{Context, Poll, Wake, Waker};
use std::thread;
use std::time::{Duration, Instant};

use tutti_buffers::Float;
use tutti_graph::{BackgroundWork, Due, WorkContext, WorkError, WorkHandle, WorkQueue};
use tutti_param::{ParamId, Stamp};
use tutti_plugin::raw_window_handle::HasWindowHandle;
use tutti_plugin::server::futures_core::Stream;
use tutti_plugin::server::{
    self, Controller, Editor, Plugin, Reply, Report, Reports, Server, ValueMark,
};
use tutti_plugin::{
    Capacity, Deactivated, EditorSize, Error, ErrorKind, Failed, Host, Layout, NoteName, Output,
    PluginSource, PresetLocation, ProgramList, Setup, State, StatePurpose, TrackInfo,
};
use tutti_plugin_types::rgb::RGBA8;
use tutti_plugin_types::{
    Accepts, AutomationState, ControlMapping, ControlPage, MenuAction, MenuItem, ParamInfo,
    PortConfigId, hosting,
};
use tutti_rt_lock::Mutex;
use tutti_units::{Normalized, Seconds};

use crate::events::{EventQueue, NewerWrites, PluginEvent, PluginEvents};
use crate::follow::{NoticeAction, ValueFollower};
use crate::hosting::InServer;
use crate::losses::PluginLosses;
use crate::params::{Asked, Question};
use crate::params::{ParamCells, WriteRoute};
use crate::plugin::{
    HostedConfig, HostedPlugin, Origin, PluginIdentity, PluginState, check_saved_id, named,
    no_origin_error, shared_placeholder, shared_plugin, skip_unsupported, write_route,
};
use crate::port_choice::{PortChange, PortChoice, PortConfigs};
use crate::process::{LoadedInServer, PluginProcess};
use crate::processor::{ConversionBuffers, ConvertedProcessor, PluginProcessor};
use crate::saved::{PluginSettings, SavedPlugin};
use crate::shared_plugin::{Absence, ActivatedPlugin, SharedPlugin};

/// Sends the answer of a queued call, once the lock of the controller is let go.
type AnswerCall = Box<dyn FnOnce() + Send>;
/// A call made while the plugin restarts: started once its controller is back, or answered with
/// an error where there is none.
type QueuedCall = Box<dyn FnOnce(Option<&mut Controller>) -> AnswerCall + Send>;

/// Where the plugin's controller is.
///
/// Its lock is held to start a call, never to wait for one.
#[expect(clippy::large_enum_variant, reason = "one for each plugin")]
enum ControllerSlot {
    Here(Controller),
    /// The work has it, to activate the plugin anew. Calls made meanwhile wait here.
    Restarting(Vec<QueuedCall>),
    /// The server has ended, or the plugin is closed or could not be activated again.
    Gone,
}

impl ControllerSlot {
    fn controller_here(&mut self) -> Option<&mut Controller> {
        match self {
            Self::Here(controller) => Some(controller),
            Self::Restarting(_) | Self::Gone => None,
        }
    }
}

/// What the plugin said at its activation, for the calls that answer at once.
#[derive(Default)]
struct ActivationAnswers {
    writable: Vec<(ParamId, Option<(ErrorKind, String)>)>,
    bypass_param: Option<ParamId>,
    has_editor: bool,
}

impl ActivationAnswers {
    fn new(controller: &mut Controller) -> Self {
        let writable = controller.check_writable().into_iter();
        Self {
            writable: writable
                .map(|(id, why)| (id, why.err().map(|why| (why.kind(), why.to_string()))))
                .collect(),
            bypass_param: controller.bypass_param(),
            has_editor: controller.editor().is_some(),
        }
    }
}

/// How soon the work looks again while something waits for the plugin.
const WAIT_WHILE_PENDING: Duration = Duration::from_millis(20);
/// How often it looks with nothing to do.
const WAIT_WHILE_IDLE: Duration = Duration::from_secs(1);
/// The processor of a plugin in a server.
pub(crate) type Processor<F> = PluginProcessor<server::Processor<F>, server::Processor<f32>>;

impl<F: Float> Processor<F> {
    fn accepts(&self) -> &Accepts {
        match self {
            Self::InGraphSamples(processor) => processor.accepts(),
            Self::Converted(converted) => converted.processor.accepts(),
        }
    }
}

/// Closes the plugin. The reply is not waited for: the server closes it.
fn close<F: Float>(controller: Controller, processor: Processor<F>) {
    match processor {
        PluginProcessor::InGraphSamples(processor) => drop(controller.close(processor)),
        PluginProcessor::Converted(converted) => drop(controller.close(converted.processor)),
    }
}

/// What [`deactivate`] returns where it could not: both halves where the server kept them, and why.
type DeactivateError<F> = (Option<Box<(Controller, Processor<F>)>>, Error);

/// Deactivates the plugin.
fn deactivate<F: Float>(
    controller: Controller,
    processor: Processor<F>,
) -> Result<Deactivated<Plugin>, DeactivateError<F>> {
    match processor {
        PluginProcessor::InGraphSamples(processor) => {
            controller.deactivate(processor).wait().map_err(|failed| {
                let (kept, error) = failed.into_parts();
                let kept = kept.map(|(c, p)| Box::new((c, PluginProcessor::InGraphSamples(p))));
                (kept, error)
            })
        }
        PluginProcessor::Converted(converted) => {
            let ConvertedProcessor {
                processor,
                conversion_buffers,
            } = *converted;
            controller.deactivate(processor).wait().map_err(|failed| {
                let (kept, error) = failed.into_parts();
                let kept = kept.map(|(controller, processor)| {
                    let converted = Box::new(ConvertedProcessor {
                        processor,
                        conversion_buffers,
                    });
                    Box::new((controller, PluginProcessor::Converted(converted)))
                });
                (kept, error)
            })
        }
    }
}

/// Activates `plugin` in the samples `F`, or in `f32` if it takes no `F`.
async fn activate<F: Float>(
    plugin: Plugin,
    setup: &Setup,
) -> Result<(Controller, Processor<F>), (Option<Plugin>, Error)> {
    let (plugin, refused) = match plugin.activate::<F>(setup.clone()).await {
        Ok((controller, processor)) => {
            return Ok((controller, PluginProcessor::InGraphSamples(processor)));
        }
        Err(failed) => failed.into_parts(),
    };
    let Some(plugin) = plugin else {
        return Err((None, refused));
    };
    if refused.kind() != ErrorKind::Unsupported {
        return Err((Some(plugin), refused));
    }
    match plugin.activate::<f32>(setup.clone()).await {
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

/// How long the work waits for the block of a flush.
const FLUSH_TIMEOUT: Duration = Duration::from_millis(500);

/// What the work is asked to do.
enum WorkRequest {
    Save(hosting::ReplySender<SavedPlugin, Error>),
    Restore(
        Box<SavedPlugin>,
        u64,
        hosting::ReplySender<NewerWrites, Error>,
    ),
    Reload(Reply<LoadedInServer>, hosting::ReplySender<(), Error>),
    ChangePorts(PortChange, hosting::ReplySender<(), Error>),
}

/// What is left of a plugin once its server has ended.
#[derive(Clone, Debug, Default)]
struct LastKnownState {
    /// The state it was loaded with, last saved or last restored.
    state: Option<State>,
    is_bypassed: bool,
}

/// The restores asked for so far. Taken under the lock of the cells' writes where both are, so
/// that a restore forgets the writes before it and is counted at once.
#[derive(Clone, Copy, Debug, Default)]
struct RestoresAsked {
    /// The number of the latest: one asked later replaces what an earlier one leaves.
    count: u64,
    /// The stamp of the writes at the latest, or `None` where no work was left to take it.
    /// What is written from then on wins over every restore still to run.
    since: Option<Stamp>,
}

/// What the `HostedPlugin` and its work share. The order of its locks is that of
/// [`SharedPlugin`]: `controller` first, and none of the others with another, except
/// `restores`.
struct SharedWithWork {
    controller: Mutex<ControllerSlot>,
    activation_answers: Mutex<ActivationAnswers>,
    /// `None` once no work will take one: what is asked then is answered with an error at once.
    requests: Mutex<Option<VecDeque<WorkRequest>>>,
    /// The restores and changes of ports that are queued or running: a save follows them.
    unfinished_changes: AtomicUsize,
    restores: Mutex<RestoresAsked>,
    last_known_state: Mutex<LastKnownState>,
    /// The server it runs in, where the crate has it: not for a plugin handed over.
    server: Mutex<Option<Server>>,
    /// The file it was loaded from, which an Audio Unit has none of.
    path: Option<PathBuf>,
    events: Arc<EventQueue>,
    is_closed: AtomicBool,
}

/// What a `HostedPlugin` in a server keeps beside what its nodes borrow.
pub struct InServerData<F: Float> {
    shared: Arc<SharedPlugin<Processor<F>>>,
    shared_with_work: Arc<SharedWithWork>,
    /// A placeholder has none.
    work: Option<WorkHandle>,
    origin: Origin,
}

impl<F: Float> InServerData<F> {
    /// With no controller, no work and no queue: every call that needs the plugin fails.
    pub(crate) fn placeholder(shared: Arc<SharedPlugin<Processor<F>>>) -> Self {
        let (events, _) = EventQueue::new(shared.counters.events.clone());
        let shared_with_work = Arc::new(SharedWithWork {
            controller: Mutex::new(ControllerSlot::Gone),
            activation_answers: Mutex::new(ActivationAnswers::default()),
            requests: Mutex::new(None),
            unfinished_changes: AtomicUsize::new(0),
            restores: Mutex::new(RestoresAsked::default()),
            last_known_state: Mutex::new(LastKnownState::default()),
            path: None,
            server: Mutex::new(None),
            events,
            is_closed: AtomicBool::new(false),
        });
        Self {
            shared,
            shared_with_work,
            work: None,
            origin: None,
        }
    }
}

impl<F: Float> std::fmt::Debug for InServerData<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InServerData").finish_non_exhaustive()
    }
}

fn gone_error(call: &str) -> Error {
    Error::new(
        ErrorKind::Gone,
        format!("{call}: the plugin's server has ended, or it could not be activated again"),
    )
}

impl<F: Float> Drop for InServerData<F> {
    /// The last handle and the last node are gone: the plugin is closed.
    fn drop(&mut self) {
        let processor = self.shared.close();
        self.shared_with_work
            .is_closed
            .store(true, Ordering::Release);
        // A restart has the controller: the work closes it.
        let slot = std::mem::replace(
            &mut *self.shared_with_work.controller.lock(),
            ControllerSlot::Gone,
        );
        if let ControllerSlot::Here(controller) = slot {
            match processor {
                // The reply is not waited for: the server closes the plugin.
                Some(processor) => close(controller, processor),
                None => drop(controller),
            }
        }
        // Not left to the work: with a queue that nobody serves, it would keep the server's
        // process. A server with other handles stays.
        let server = self.shared_with_work.server.lock().take();
        drop(server);
        *self.shared_with_work.requests.lock() = None;
        self.shared_with_work.events.close();
        if let Some(work) = &self.work {
            work.cancel();
        }
    }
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

/// Activates `plugin` with the ports of `choice`. On an error returns the plugin too, unless its
/// server has ended.
async fn activate_with_ports<F: Float>(
    mut plugin: Plugin,
    config: &HostedConfig,
    choice: &PortChoice,
) -> Result<NewActivation<F>, (Option<Plugin>, Error)> {
    let ports_read = async {
        if let Some(id) = choice.config
            && plugin.current_port_config().await.unwrap_or_default() != Some(id)
        {
            plugin.select_port_config(id).await?;
        }
        let port_configs = PortConfigs {
            // A plugin that cannot say has none to choose from.
            offered: plugin.port_configs().await.unwrap_or_default(),
            current: plugin.current_port_config().await.unwrap_or_default(),
        };
        Ok::<_, Error>((port_configs, plugin.ports().await?))
    };
    let (port_configs, ports) = match ports_read.await {
        Ok(read) => read,
        Err(error) => return Err((Some(plugin), error)),
    };
    let layout = choice.layout.clone();
    let setup = config.setup(layout.unwrap_or_else(|| Layout::default_for(&ports)));
    let (controller, processor) = activate::<F>(plugin, &setup).await?;
    Ok(NewActivation {
        controller,
        processor,
        setup,
        port_configs,
    })
}

/// Activates with `first_choice`, and if that fails with `second_choice`. Returns what it was
/// activated with, and why not with the first.
async fn activate_or_fall_back<F: Float>(
    plugin: Plugin,
    config: &HostedConfig,
    first_choice: &PortChoice,
    second_choice: &PortChoice,
) -> Result<(NewActivation<F>, Option<Error>), Error> {
    match activate_with_ports(plugin, config, first_choice).await {
        Ok(activated) => Ok((activated, None)),
        Err((Some(plugin), error)) => {
            match activate_with_ports(plugin, config, second_choice).await {
                Ok(activated) => Ok((activated, Some(error))),
                Err(_) => Err(error),
            }
        }
        Err((None, error)) => Err(error),
    }
}

/// What a failure to make a plugin a node hands back: the plugin and its reports, unless they are
/// gone with their server.
type ReturnedPlugin = Option<(Plugin, Reports)>;

/// Loads a plugin whose server was asked for it with `loading`.
fn build_when_loaded<F: Float>(
    loading: Reply<LoadedInServer>,
    origin: Origin,
    config: HostedConfig,
    saved: Option<SavedPlugin>,
    queue: WorkQueue,
) -> Reply<(HostedPlugin<F, InServer>, PluginEvents)> {
    let mut loading = Box::pin(async move {
        let (server, plugin, reports) = loading.await?;
        let server = Some(server);
        let built = build_hosted(plugin, reports, server, origin, config, saved, queue).await;
        built.map_err(Error::from)
    });
    hosting::from_poll(move |cx| loading.as_mut().poll(cx))
}

/// Activates a loaded plugin and gives its work to `queue`.
async fn build_hosted<F: Float>(
    plugin: Plugin,
    reports: Reports,
    server: Option<Server>,
    origin: Origin,
    config: HostedConfig,
    saved: Option<SavedPlugin>,
    queue: WorkQueue,
) -> Result<(HostedPlugin<F, InServer>, PluginEvents), Failed<ReturnedPlugin>> {
    let source = plugin.source().clone();
    let activating = activate_hosted(plugin, reports, server, origin, config, saved, queue);
    activating.await.map_err(|failed| named(failed, &source))
}

/// What [`build_hosted`] does, with errors that do not name the plugin yet.
async fn activate_hosted<F: Float>(
    mut plugin: Plugin,
    mut reports: Reports,
    server: Option<Server>,
    origin: Origin,
    config: HostedConfig,
    saved: Option<SavedPlugin>,
    queue: WorkQueue,
) -> Result<(HostedPlugin<F, InServer>, PluginEvents), Failed<ReturnedPlugin>> {
    let path = plugin.source().path().map(Path::to_owned);
    if let Some(saved) = &saved
        && let Err(error) = check_saved_id(saved, &plugin.plugin_id(), "load")
    {
        return Err(Failed::new(Some((plugin, reports)), error));
    }
    let state = saved.as_ref().and_then(|saved| saved.state.clone());
    if let Some(state) = &state
        && let Err(error) = plugin.restore(state, StatePurpose::Project).await
    {
        return Err(Failed::new(Some((plugin, reports)), error));
    }
    let infos = match plugin.params().await {
        Ok(infos) => infos,
        Err(error) => return Err(Failed::new(Some((plugin, reports)), error)),
    };
    let plugin_identity = PluginIdentity {
        plugin_id: plugin.plugin_id(),
        name: plugin.name().to_owned(),
        vendor: plugin.vendor().map(str::to_owned),
        version: plugin.version().map(str::to_owned),
    };
    let activated = activate_with_ports::<F>(plugin, &config, &config.port_choice()).await;
    let NewActivation {
        mut controller,
        mut processor,
        setup,
        port_configs,
    } = match activated {
        Ok(activated) => activated,
        Err((plugin, error)) => {
            return Err(Failed::new(plugin.map(|plugin| (plugin, reports)), error));
        }
    };
    // From here on, only a server that has ended makes this fail.
    let lost = |error| Failed::new(None, error);
    set_pending_values(&mut controller, state.as_ref());
    let is_bypassed = saved
        .as_ref()
        .is_some_and(|saved| saved.is_bypassed == Some(true));
    if let Some(saved) = &saved {
        for (id, value) in saved.values_over_state() {
            // One the plugin no longer has is left out.
            let _ = controller.set(id, value);
        }
        // After the values: that of its bypass parameter may be from before it was bypassed.
        if let Some(is_bypassed) = saved.is_bypassed
            && (is_bypassed || controller.bypass_param().is_some())
        {
            skip_unsupported(controller.set_bypass(is_bypassed).await).map_err(lost)?;
        }
    }
    let asked = controller.read_values().map_err(lost)?;
    let mut earlier = VecDeque::new();
    let values = loop {
        let report = poll_fn(|cx| Pin::new(&mut reports).poll_next(cx)).await;
        match report {
            Some(Report::ValuesRead { at, values }) if at == asked => break values,
            Some(Report::Ended(_)) | None => return Err(lost(gone_error("load"))),
            Some(report) => earlier.push_back(report),
        }
    };
    let cells = Arc::new(parameter_cells(
        &mut controller,
        &processor,
        &infos,
        &values,
    ));
    let description = ActivatedPlugin {
        format: controller.plugin_id().format(),
        activation: controller.activation().clone(),
        accepts: processor.accepts().clone(),
        setup,
        port_configs,
        is_converted: matches!(processor, PluginProcessor::Converted(_)),
        ports_and_latency_version: 0,
    };
    let mut flush_output = Output::new(&description.setup.capacity);
    // No node plays it before it has what was set.
    let flushes = flushes_needed(&controller, &config.capacity);
    deliver_values(&mut processor, &mut flush_output, flushes);
    let bypass_param = controller.bypass_param();
    let answers = ActivationAnswers::new(&mut controller);
    let losses = PluginLosses::new();
    let shared = shared_plugin(
        processor,
        &config,
        description,
        plugin_identity,
        cells,
        losses,
    );
    shared.cells.set_bypass_param(bypass_param);
    let (events, app_events) = EventQueue::new(shared.counters.events.clone());
    let shared_with_work = Arc::new(SharedWithWork {
        controller: Mutex::new(ControllerSlot::Here(controller)),
        activation_answers: Mutex::new(answers),
        requests: Mutex::new(Some(VecDeque::new())),
        unfinished_changes: AtomicUsize::new(0),
        restores: Mutex::new(RestoresAsked::default()),
        last_known_state: Mutex::new(LastKnownState { state, is_bypassed }),
        path,
        server: Mutex::new(server),
        events,
        is_closed: AtomicBool::new(false),
    });
    let work = queue.add(Box::new(PluginWork {
        shared: Arc::clone(&shared),
        shared_with_work: Arc::clone(&shared_with_work),
        reports,
        is_listening: false,
        unhandled_reports: earlier,
        follower: ValueFollower::default(),
        has_changed: false,
        values_request: None,
        must_read_values: false,
        flush_output,
        config: config.clone(),
    }));
    let _ = shared.work_notifier.set(work.notifier().clone());
    // A write wakes the work, which gives it to the plugin if no block does.
    let _ = shared
        .cells
        .writes
        .lock()
        .set_notifier(work.notifier().clone());
    let hosting_data = Arc::new(InServerData {
        shared: Arc::clone(&shared),
        shared_with_work,
        work: Some(work),
        origin,
    });
    Ok((
        HostedPlugin {
            shared,
            config,
            hosting_data,
        },
        app_events,
    ))
}

/// The cells of the parameters of an active plugin.
fn parameter_cells<F: Float>(
    controller: &mut Controller,
    processor: &Processor<F>,
    infos: &[Result<ParamInfo, Error>],
    values: &[(ParamId, Normalized)],
) -> ParamCells {
    let writable = controller.check_writable();
    let accepts = processor.accepts();
    let parameters = infos.iter().filter_map(|info| {
        let info = info.as_ref().ok()?;
        let id = info.id();
        let value = values.iter().find(|(of, _)| *of == id)?.1;
        let is_set = writable.iter().any(|(of, why)| *of == id && why.is_ok());
        let is_pushed = accepts.check_automation(id).is_ok();
        Some((info, value, write_route(is_pushed, is_set)))
    });
    ParamCells::new(parameters.collect())
}

impl<F: Float> HostedPlugin<F, InServer> {
    /// Creates a plugin that stands in for one that could not be loaded, from what was saved of
    /// it, so that a project opens whole.
    ///
    /// Its node has the ports the plugin had, so its wires stay. It passes the sound of a main
    /// input to the main output, and is silent without one. Its
    /// [controls](Self::controls) are the saved parameters.
    ///
    /// [`save`](Self::save) returns `saved` as it was given, so that nothing of the plugin is
    /// lost when the project is saved again. A value you set meanwhile is not in it:
    /// keep such values yourself. Calls that need the plugin answer [`ErrorKind::Gone`], and
    /// [`state`](Self::state) is [`PluginState::Placeholder`]. For a plugin in your own process,
    /// use [`placeholder_in_process`](HostedPlugin::placeholder_in_process).
    ///
    /// A plugin that has only moved, or is elsewhere on this computer than on the one the project
    /// was made on, needs no placeholder: see [`load_saved`](Self::load_saved). The
    /// [path](SavedPlugin::path) is that of one computer, and can hold the name of its user.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::path::PathBuf;
    /// use tutti_nodes_plugin::{HostedPlugin, SavedPlugin};
    ///
    /// /// `found` is what your scan says of `saved.id` on this computer.
    /// fn open(saved: SavedPlugin, found: Option<PathBuf>) {
    ///     match found {
    ///         // It is here: load this with `load_saved`.
    ///         Some(path) => {
    ///             let moved = saved.with_path(path);
    ///         }
    ///         None => {
    ///             let plugin = HostedPlugin::<f32>::placeholder(saved);
    ///             // Wire its node as you would the plugin's.
    ///         }
    ///     }
    /// }
    /// ```
    #[must_use]
    pub fn placeholder(saved: SavedPlugin) -> Self {
        let shared = shared_placeholder(saved);
        let config = HostedConfig::new(&tutti_graph_node::RenderConfig::default());
        let hosting_data = Arc::new(InServerData::placeholder(Arc::clone(&shared)));
        Self {
            shared,
            config,
            hosting_data,
        }
    }

    /// Loads the plugin `source` names in `process`, ready to play: what has to be done for it
    /// from then on is background work of `queue`, so serve the queue. What happens to it comes
    /// as the second value. To load one of your project, use [`load_saved`](Self::load_saved).
    ///
    /// The queue is your graph's, [`GraphParts::work_queue`](tutti_graph::GraphParts::work_queue),
    /// or one of your own. With a queue that nobody serves, this works, but
    /// [`restore`](Self::restore), [`reload`](Self::reload),
    /// [`select_port_config`](Self::select_port_config) and [`set_layout`](Self::set_layout) are
    /// never answered, nor is a [`save`](Self::save) after any of them.
    ///
    /// A queue closes when its graph is dropped, and then the plugin gets no more work: the events
    /// end, restarts no longer happen, and [`restore`](Self::restore), [`reload`](Self::reload)
    /// and changes of ports answer with an error. [`save`](Self::save) still answers.
    ///
    /// # Errors
    ///
    /// Those of loading and activating a plugin, and [`ErrorKind::Gone`] if the server ends.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_nodes_plugin::{HostedConfig, HostedPlugin, PluginNodeConfig, PluginSettings};
    /// use tutti_nodes_plugin::TransportPublisher;
    /// use tutti_nodes_plugin::tutti_graph_node::RenderConfig;
    /// use tutti_nodes_plugin::tutti_plugin::{ChildProgram, Host};
    /// use tutti_graph::WorkQueue;
    ///
    /// fn load(
    ///     program: &ChildProgram,
    ///     queue: &WorkQueue,
    ///     transport: &TransportPublisher,
    /// ) -> Result<(), Box<dyn std::error::Error>> {
    ///     let config = HostedConfig::new(&RenderConfig::default());
    ///     let settings = PluginSettings::new();
    ///     let host = Host::new("my app", "1.0");
    ///     // In a process of its own.
    ///     let (plugin, events) =
    ///         HostedPlugin::<f32>::load(program, "Synth.clap", &host, config, settings, queue)
    ///             .wait()?;
    ///     let node = plugin.node(PluginNodeConfig::new(transport))?;
    ///     // Add the node to the graph and wire it. The plugin stays here.
    ///     Ok(())
    /// }
    /// ```
    pub fn load(
        process: impl Into<PluginProcess>,
        source: impl Into<PluginSource>,
        host: &Host,
        mut config: HostedConfig,
        settings: PluginSettings,
        queue: &WorkQueue,
    ) -> Reply<(Self, PluginEvents)> {
        config.settings = settings;
        let source = source.into();
        let loading = process.into().load(source.clone(), host);
        let origin = Some((source, host.clone()));
        build_when_loaded(loading, origin, config, None, queue.clone())
    }

    /// Loads a plugin as it was [saved](Self::save), as [`load`](Self::load) does: from the file
    /// or the id it was saved with ([`SavedPlugin::source`]), with its
    /// [settings](SavedPlugin::settings), and with its state, which it is given before it is
    /// activated, so that its latency and ports are those of the state from the start. The values
    /// and the bypass go over the state. To change a setting, change it in `saved`.
    ///
    /// The [path](SavedPlugin::path) is that of one computer. For a plugin that has moved, or a
    /// project made on another computer, look the [id](SavedPlugin::id) up in your own scan of
    /// the plugins here and load `saved.with_path(found)`. Where none is found, a
    /// [placeholder](Self::placeholder) keeps its place in your project.
    ///
    /// # Errors
    ///
    /// Those of [`load`](Self::load), and those of restoring the state.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_graph::WorkQueue;
    /// use tutti_nodes_plugin::{HostedConfig, HostedPlugin, SavedPlugin};
    /// use tutti_nodes_plugin::tutti_graph_node::RenderConfig;
    /// use tutti_nodes_plugin::tutti_plugin::{ChildProgram, Host};
    /// use tutti_nodes_plugin::tutti_plugin::scan::{Database, Scanner};
    ///
    /// fn open(
    ///     program: &ChildProgram,
    ///     queue: &WorkQueue,
    ///     saved: SavedPlugin,
    /// ) -> Result<(), Box<dyn std::error::Error>> {
    ///     // What is installed on this computer. An app keeps the database and scans now and
    ///     // then, not for each plugin it opens.
    ///     let mut database = Database::new();
    ///     let scanner = Scanner::new(program, "scan-state")?.with_standard_folders();
    ///     for _step in scanner.scan(&mut database) {}
    ///     // An Audio Unit has no record: the system finds it by its id.
    ///     let record = database
    ///         .plugins()
    ///         .find(|found| found.plugin.id == saved.id)
    ///         .and_then(|found| found.record);
    ///     let saved = match record {
    ///         Some(record) => saved.with_path(&record.file.path),
    ///         None => saved,
    ///     };
    ///     let config = HostedConfig::new(&RenderConfig::default());
    ///     let host = Host::new("my app", "1.0");
    ///     let loading = HostedPlugin::<f32>::load_saved(program, &saved, &host, config, queue);
    ///     let plugin = match loading.wait() {
    ///         Ok((plugin, _events)) => plugin,
    ///         Err(error) => {
    ///             eprintln!("{} cannot be loaded: {error}", saved.name);
    ///             HostedPlugin::placeholder(saved)
    ///         }
    ///     };
    ///     Ok(())
    /// }
    /// ```
    pub fn load_saved(
        process: impl Into<PluginProcess>,
        saved: &SavedPlugin,
        host: &Host,
        mut config: HostedConfig,
        queue: &WorkQueue,
    ) -> Reply<(Self, PluginEvents)> {
        config.settings = saved.settings.clone();
        let source = saved.source();
        let loading = process.into().load(source.clone(), host);
        let origin = Some((source, host.clone()));
        build_when_loaded(loading, origin, config, Some(saved.clone()), queue.clone())
    }

    /// Takes a plugin you loaded in a server yourself, with the `reports` that came with it,
    /// activates it and goes on as [`load`](Self::load) does: `load` is
    /// [`Server::load`] followed by this.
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
    /// The plugin closes when its last handle and its last node are gone, and in its server a
    /// moment after that, not at once.
    /// Until then an edit of an ARA document that removes what the plugin plays answers
    /// [`ErrorKind::Busy`]: try it again. The bound instance's calls answer [`ErrorKind::Gone`]
    /// once it is closed.
    ///
    /// # Errors
    ///
    /// Those of activating a plugin. The error hands back
    /// the plugin and its reports, to set right what failed and call this again with what you had
    /// set up still in place: [`into_inner`](Failed::into_inner). It holds `None` where the
    /// server has ended, which takes the plugin with it.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::time::Duration;
    /// use tutti_graph::WorkQueue;
    /// use tutti_nodes_plugin::{HostedConfig, HostedPlugin, PluginSettings};
    /// use tutti_nodes_plugin::tutti_graph_node::RenderConfig;
    /// use tutti_nodes_plugin::tutti_plugin::Host;
    /// use tutti_nodes_plugin::tutti_plugin::server::Server;
    ///
    /// fn load(server: &Server, queue: &WorkQueue) -> Result<(), Box<dyn std::error::Error>> {
    ///     let limit = Duration::from_secs(10);
    ///     let (loaded, reports) = server
    ///         .load("Synth.clap", &Host::new("my app", "1.0"))
    ///         .wait_timeout(limit)?;
    ///     // The plugin is not active yet: set it up.
    ///     let config = HostedConfig::new(&RenderConfig::default());
    ///     let settings = PluginSettings::new();
    ///     let (plugin, events) =
    ///         HostedPlugin::<f32>::from_plugin(loaded, reports, config, settings, queue)
    ///             .wait()?;
    ///     Ok(())
    /// }
    /// ```
    #[expect(
        clippy::type_complexity,
        reason = "the reply of `load`, with the plugin in its error"
    )]
    pub fn from_plugin(
        plugin: Plugin,
        reports: Reports,
        mut config: HostedConfig,
        settings: PluginSettings,
        queue: &WorkQueue,
    ) -> Reply<(Self, PluginEvents), Failed<Option<(Plugin, Reports)>>> {
        config.settings = settings;
        let building = build_hosted(plugin, reports, None, None, config, None, queue.clone());
        let mut building = Box::pin(building);
        hosting::from_poll(move |cx| building.as_mut().poll(cx))
    }

    /// Starts a call of the controller. While the plugin restarts, the call waits for it.
    fn ask_controller<T: Send + 'static>(
        &self,
        call: &'static str,
        ask: impl FnOnce(&mut Controller) -> Reply<T> + Send + 'static,
    ) -> Reply<T> {
        match &mut *self.hosting_data.shared_with_work.controller.lock() {
            ControllerSlot::Here(controller) => ask(controller),
            ControllerSlot::Restarting(calls) => {
                let (reply_sender, reply) = hosting::channel();
                calls.push(Box::new(move |controller| {
                    let asked = match controller {
                        Some(controller) => ask(controller),
                        None => Reply::ready(Err(gone_error(call))),
                    };
                    Box::new(move || reply_sender.send(asked.wait()))
                }));
                reply
            }
            ControllerSlot::Gone => Reply::ready(Err(gone_error(call))),
        }
    }

    /// As [`ask_controller`](Self::ask_controller), for a call that may change the plugin's
    /// values: it gets the app's, which are older, before it.
    fn ask_change<T: Send + 'static>(
        &self,
        call: &'static str,
        ask: impl FnOnce(&mut Controller) -> Reply<T> + Send + 'static,
    ) -> Reply<T> {
        let shared = Arc::clone(&self.shared);
        self.ask_controller(call, move |controller| {
            give_before_change(&shared, controller);
            ask(controller)
        })
    }

    /// As [`queue_request`](Self::queue_request), for what changes the plugin's state or ports.
    fn queue_change<T>(
        &self,
        request: impl FnOnce(hosting::ReplySender<T, Error>) -> WorkRequest,
    ) -> Reply<T> {
        let shared_with_work = &self.hosting_data.shared_with_work;
        shared_with_work
            .unfinished_changes
            .fetch_add(1, Ordering::AcqRel);
        self.queue_request(request)
    }

    fn queue_request<T>(
        &self,
        request: impl FnOnce(hosting::ReplySender<T, Error>) -> WorkRequest,
    ) -> Reply<T> {
        let (reply_sender, reply) = hosting::channel();
        let request = request(reply_sender);
        // With no queue left the request is dropped here, and so its reply fails.
        if let Some(requests) = self.hosting_data.shared_with_work.requests.lock().as_mut() {
            requests.push_back(request);
        }
        self.shared.notify_work();
        reply
    }

    /// Returns everything to keep of the plugin in a project. The values you set before are in it:
    /// in the plugin's state, or [beside it](crate::SavedParameter::is_unconfirmed) where the
    /// plugin had not said that it had them, and then written over it on load. Saving changes
    /// nothing that is heard.
    ///
    /// The plugin is asked itself, so the reply is answered with nothing rendered and no work
    /// queue served. It follows a [`restore`](Self::restore) or a change of ports that was asked
    /// before and is not done, which the work queue makes: if nobody serves the queue, a `save`
    /// after one of those is never answered.
    ///
    /// A plugin whose server has ended is saved too, with what was last known of it: see
    /// [`SavedPlugin`]. One that ended before any save, and was loaded with no state, has no
    /// state then; its parameters are kept. No state is taken at each load for this.
    pub fn save(&self) -> Reply<SavedPlugin> {
        if let Some(saved) = &self.shared.placeholder {
            return Reply::ready(Ok(SavedPlugin::clone(saved)));
        }
        let shared_with_work = &self.hosting_data.shared_with_work;
        let follows_change = shared_with_work.requests.lock().is_some()
            && shared_with_work.unfinished_changes.load(Ordering::Acquire) > 0;
        if !follows_change {
            let path = shared_with_work.path.clone();
            match &mut *shared_with_work.controller.lock() {
                ControllerSlot::Here(controller) => {
                    return ask_to_save(&self.shared, shared_with_work, controller, path);
                }
                ControllerSlot::Gone => {
                    let saved = save_of_ended(&self.shared, shared_with_work, path);
                    return Reply::ready(Ok(saved));
                }
                // The work restarts it, and saves it after.
                ControllerSlot::Restarting(_) => {}
            }
        }
        self.queue_request(WorkRequest::Save)
    }

    /// Gives the plugin what was saved from it: its ports, its state and its bypass. The values
    /// you set before the call are replaced. One you set after it wins, also before the queue has
    /// taken the request: the reply names those parameters.
    ///
    /// The groups and the bend range of the [settings](SavedPlugin::settings) stay as the plugin
    /// was loaded with. If the ports are then others, its nodes are silent and
    /// [`PluginEvent::NeedsNewNode`] says so.
    ///
    /// The plugin's background work does it. Its nodes are silent while the plugin loads the
    /// state, which takes as long as a load does at most: 300 s unless the
    /// [server](PluginProcess) sets another limit, and without end for a server made
    /// `without_load`. If nobody serves the work queue, the restore does not begin: the plugin
    /// sounds as before, and the reply is never answered.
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
        let saved = Box::new(saved.clone());
        let shared_with_work = &self.hosting_data.shared_with_work;
        // What was set before this call is replaced. What is set from here on stays written, or
        // is seen to be newer, and wins.
        let is_served = shared_with_work.requests.lock().is_some();
        let count = |since| {
            let mut restores = shared_with_work.restores.lock();
            restores.count += 1;
            restores.since = since;
            restores.count
        };
        let number = if is_served {
            let mut writes = self.shared.cells.writes.lock();
            writes.forget_writes();
            // Nor is what a block had, or was refused, given again.
            self.shared.cells.forget_blocks();
            let since = writes.stamp();
            count(Some(since))
        } else {
            count(None)
        };
        self.queue_change(|reply_sender| WorkRequest::Restore(saved, number, reply_sender))
    }

    /// Loads the plugin again in `process`, with the state it has. Use it after
    /// [`PluginEvent::NeedsReload`] or [`PluginEvent::Ended`].
    ///
    /// A server that ended takes the plugin's state with it: the plugin then gets the state it had
    /// when it was last loaded, saved or restored here, and the values of its parameters. Save now
    /// and then to lose little.
    ///
    /// The plugin's nodes play on, unless it comes back with another latency or other ports.
    ///
    /// A plugin of a shared server that is loaded again in a new process shares it no more. The
    /// others of that server stay where they are.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Unsupported`] for a plugin [you handed over](Self::from_plugin), and those of
    /// loading and activating a plugin.
    pub fn reload(&self, process: impl Into<PluginProcess>) -> Reply<()> {
        if self.shared.placeholder.is_some() {
            return Reply::ready(Err(gone_error("reload")));
        }
        let Some((source, host)) = &self.hosting_data.origin else {
            return Reply::ready(Err(no_origin_error("reload")));
        };
        let loading = process.into().load(source.clone(), host);
        self.queue_change(|reply_sender| WorkRequest::Reload(loading, reply_sender))
    }

    /// Selects one of the plugin's [port configurations](Self::port_configs). The plugin is
    /// deactivated and activated again, with the default channels of the new ports.
    ///
    /// Its nodes are silent meanwhile. If the ports are then others, the nodes stay silent and
    /// [`PluginEvent::NeedsNewNode`] says so: make a new node and wire it.
    ///
    /// The reply is answered by the plugin's background work. On an error the plugin is active
    /// as before.
    pub fn select_port_config(&self, id: PortConfigId) -> Reply<()> {
        self.queue_change(|reply_sender| {
            WorkRequest::ChangePorts(PortChange::Select(id), reply_sender)
        })
    }

    /// Changes which audio ports are on and their channels, such as to switch a sidechain on.
    /// Make `layout` from the one in [`activation`](Self::activation). The plugin is deactivated
    /// and activated again, and the layout is kept from then on.
    ///
    /// Its nodes are silent meanwhile. If the ports are then others, the nodes stay silent and
    /// [`PluginEvent::NeedsNewNode`] says so: make a new node and wire it.
    ///
    /// The reply is answered by the plugin's background work. On an error the plugin is active
    /// as before.
    pub fn set_layout(&self, layout: Layout) -> Reply<()> {
        self.queue_change(|reply_sender| {
            WorkRequest::ChangePorts(PortChange::Layout(layout), reply_sender)
        })
    }

    /// Returns, for each parameter, whether a value can be written to it, and why not, as the
    /// plugin said when it was last activated.
    #[must_use]
    pub fn check_writable(&self) -> Vec<(ParamId, Result<(), Error>)> {
        let answers = self.hosting_data.shared_with_work.activation_answers.lock();
        let writable = answers.writable.iter();
        writable
            .map(|(id, why)| {
                let why = why
                    .as_ref()
                    .map(|(kind, message)| Error::new(*kind, message.clone()));
                (*id, why.map_or(Ok(()), Err))
            })
            .collect()
    }

    /// Returns the parameter that bypasses the plugin, if it has one.
    #[must_use]
    pub fn bypass_param(&self) -> Option<ParamId> {
        self.hosting_data
            .shared_with_work
            .activation_answers
            .lock()
            .bypass_param
    }

    /// Asks for the value in the plugin's own unit that `value` stands for.
    pub fn to_plain(&self, id: ParamId, value: Normalized) -> Reply<f64> {
        self.ask_controller("to_plain", move |c| c.to_plain(id, value))
    }

    /// Asks what value `plain`, in the plugin's own unit, stands for.
    pub fn to_normalized(&self, id: ParamId, plain: f64) -> Reply<Normalized> {
        self.ask_controller("to_normalized", move |c| c.to_normalized(id, plain))
    }

    /// Asks for the pages of controls the plugin suggests for a hardware controller.
    pub fn control_pages(&self) -> Reply<Vec<ControlPage>> {
        self.ask_controller("control_pages", Controller::control_pages)
    }

    /// Asks for the entries the plugin adds to a context menu, for `param` or for no parameter.
    pub fn menu_items(&self, param: Option<ParamId>) -> Reply<Vec<MenuItem>> {
        self.ask_controller("menu_items", move |c| c.menu_items(param))
    }

    /// Tells the plugin your user chose one of its menu entries.
    ///
    /// The plugin may answer only when the user has closed a dialog it opened, so the call has no
    /// time limit. One that hangs here is ended only with [`server`](Self::server) and
    /// [`Server::kill`].
    pub fn run_menu_item(&self, action: MenuAction) -> Reply<()> {
        self.ask_change("run_menu_item", move |c| c.run_menu_item(action))
    }

    /// Tells the plugin's editor how a parameter is automated, to show it on its control.
    pub fn show_automation(
        &self,
        id: ParamId,
        state: AutomationState,
        color: Option<RGBA8>,
    ) -> Reply<()> {
        self.ask_controller("show_automation", move |c| {
            c.show_automation(id, state, color)
        })
    }

    /// Tells the plugin's editor which hardware control a parameter is mapped to, or that it is
    /// mapped to none.
    pub fn show_mapping(&self, id: ParamId, mapping: Option<&ControlMapping>) -> Reply<()> {
        let mapping = mapping.cloned();
        self.ask_controller("show_mapping", move |c| {
            c.show_mapping(id, mapping.as_ref())
        })
    }

    /// Returns the server the plugin runs in, to end it with [`Server::kill`] or, on macOS, to
    /// give it your audio workgroup. It is `None` for a plugin [you handed
    /// over](Self::from_plugin), whose server you have.
    ///
    /// Ending it is all that ends a plugin that hangs in a call that has no limit, such as one of
    /// its [menu entries](Self::run_menu_item).
    #[must_use]
    pub fn server(&self) -> Option<Server> {
        self.hosting_data.shared_with_work.server.lock().clone()
    }

    /// Returns whether the plugin plays, restarts or has ended, as its background work last
    /// found it. It never waits for the plugin.
    #[must_use]
    pub fn state(&self) -> PluginState {
        if self.shared.placeholder.is_some() {
            return PluginState::Placeholder;
        }
        if let Some(error) = self.shared.ended() {
            return PluginState::Ended(error);
        }
        let controller = self.hosting_data.shared_with_work.controller.try_lock();
        match controller.as_deref() {
            // The lock is held for a call into the plugin, which runs then.
            Some(ControllerSlot::Restarting(_)) => PluginState::Restarting,
            _ => PluginState::Running,
        }
    }

    /// Returns the plugin's editor, its window, or `None` if it has none.
    #[must_use]
    pub fn editor(&self) -> Option<PluginEditor<'_, F>> {
        let shared_with_work = &self.hosting_data.shared_with_work;
        let is_gone = matches!(*shared_with_work.controller.lock(), ControllerSlot::Gone);
        let has_editor = !is_gone && shared_with_work.activation_answers.lock().has_editor;
        has_editor.then_some(PluginEditor { plugin: self })
    }

    /// Asks for the plugin's parameters: their ranges, units and flags.
    pub fn params(&self) -> Reply<Vec<Result<ParamInfo, Error>>> {
        self.ask_controller("params", Controller::params)
    }

    /// Asks for the text the plugin shows for a value, such as `-6.0 dB`.
    pub fn value_to_text(&self, id: ParamId, value: Normalized) -> Reply<String> {
        self.ask_controller("value_to_text", move |c| c.value_to_text(id, value))
    }

    /// Asks the plugin what value a text such as `-6.0 dB` stands for.
    pub fn text_to_value(&self, id: ParamId, text: &str) -> Reply<Normalized> {
        let text = text.to_owned();
        self.ask_controller("text_to_value", move |c| c.text_to_value(id, &text))
    }

    /// Asks for the presets the plugin itself has.
    pub fn programs(&self) -> Reply<Vec<ProgramList>> {
        self.ask_controller("programs", Controller::programs)
    }

    /// Loads a preset. Its values come into the parameters, and
    /// [`PluginEvent::ValuesRead`] says so.
    pub fn load_preset(&self, location: impl Into<PresetLocation>, key: Option<&str>) -> Reply<()> {
        let (location, key) = (location.into(), key.map(str::to_owned));
        self.ask_change("load_preset", move |c| {
            c.load_preset(location, key.as_deref())
        })
    }

    /// Asks for the names the plugin gives notes, such as those of its drums.
    pub fn note_names(&self) -> Reply<Vec<NoteName>> {
        self.ask_controller("note_names", Controller::note_names)
    }

    /// Has the plugin pass its input to its output without processing it, or ends that.
    pub fn set_bypass(&self, bypass: bool) -> Reply<()> {
        self.hosting_data
            .shared_with_work
            .last_known_state
            .lock()
            .is_bypassed = bypass;
        if self.shared.ended().is_none() && self.shared.cells.write_bypass(bypass) {
            self.shared.wake_node_and_work();
            return Reply::ready(Ok(()));
        }
        self.ask_controller("set_bypass", move |c| c.set_bypass(bypass))
    }

    /// Asks whether the plugin is bypassed.
    pub fn is_bypassed(&self) -> Reply<bool> {
        if let Some(is_bypassed) = self.shared.cells.bypass_on_its_way() {
            return Reply::ready(Ok(is_bypassed));
        }
        self.ask_controller("is_bypassed", Controller::is_bypassed)
    }

    /// Tells the plugin the name, colour and place of its track.
    pub fn set_track(&self, track: &TrackInfo) -> Reply<()> {
        let track = track.clone();
        self.ask_change("set_track", move |c| c.set_track(&track))
    }
}

/// The editor of a plugin in a server, its window: [`HostedPlugin::editor`].
///
/// Each call asks the server. The window stays open when this value is dropped: close it with
/// [`close`](Self::close). It closes with the plugin too.
pub struct PluginEditor<'a, F: Float> {
    plugin: &'a HostedPlugin<F, InServer>,
}

impl<F: Float> std::fmt::Debug for PluginEditor<'_, F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginEditor").finish_non_exhaustive()
    }
}

impl<F: Float> PluginEditor<'_, F> {
    fn ask_controller<T: Send + 'static>(
        &self,
        ask: impl FnOnce(Editor<'_>) -> Reply<T> + Send + 'static,
    ) -> Reply<T> {
        self.plugin
            .ask_controller("editor", move |controller| match controller.editor() {
                Some(editor) => ask(editor),
                None => Reply::ready(Err(gone_error("editor"))),
            })
    }

    /// Opens the editor in a window of its own with `title`.
    pub fn open_window(&self, title: &str) -> Reply<()> {
        let title = title.to_owned();
        self.ask_controller(move |mut editor| editor.open_window(&title))
    }

    /// Returns whether the editor can go inside `parent`, which the window system alone
    /// decides: it cannot on macOS or Wayland, where [`open_window`](Self::open_window) is what
    /// works. It never waits.
    #[must_use]
    pub fn can_open_in(&self, parent: &impl HasWindowHandle) -> bool {
        tutti_plugin::server::Editor::can_open_in(parent)
    }

    /// Opens the editor inside your window `parent`, at `scale`.
    ///
    /// Your window cannot wait for a plugin that is restarting: the reply then fails with
    /// [`ErrorKind::Busy`].
    pub fn open_in(&self, parent: &impl HasWindowHandle, scale: f64) -> Reply<EditorSize> {
        let shared_with_work = &self.plugin.hosting_data.shared_with_work;
        match &mut *shared_with_work.controller.lock() {
            ControllerSlot::Here(controller) => match controller.editor() {
                Some(mut editor) => editor.open_in(parent, scale),
                None => Reply::ready(Err(gone_error("editor"))),
            },
            ControllerSlot::Restarting(_) => Reply::ready(Err(Error::new(
                ErrorKind::Busy,
                "editor: the plugin is restarting",
            ))),
            ControllerSlot::Gone => Reply::ready(Err(gone_error("editor"))),
        }
    }

    /// Asks for the editor's size.
    pub fn size(&self) -> Reply<EditorSize> {
        self.ask_controller(|mut editor| editor.size())
    }

    /// Asks whether your user may resize the editor.
    pub fn can_resize(&self) -> Reply<bool> {
        self.ask_controller(|mut editor| editor.can_resize())
    }

    /// Asks which size the editor takes instead of `size`.
    pub fn adjust_size(&self, size: EditorSize) -> Reply<EditorSize> {
        self.ask_controller(move |mut editor| editor.adjust_size(size))
    }

    /// Gives the editor the size of the space your window has for it.
    pub fn set_size(&self, size: EditorSize) -> Reply<()> {
        self.ask_controller(move |mut editor| editor.set_size(size))
    }

    /// Tells the editor the scale of the screen it is on.
    pub fn set_scale(&self, scale: f64) -> Reply<()> {
        self.ask_controller(move |mut editor| editor.set_scale(scale))
    }

    /// Closes the editor.
    pub fn close(&self) -> Reply<()> {
        self.ask_controller(|mut editor| editor.close())
    }

    /// Returns whether the editor is open. It is `false` while the plugin restarts.
    #[must_use]
    pub fn is_open(&self) -> bool {
        let mut controller = self.plugin.hosting_data.shared_with_work.controller.lock();
        controller
            .controller_here()
            .and_then(Controller::editor)
            .is_some_and(|mut editor| editor.is_open())
    }
}

/// Has the plugin take what it was set, with no block.
fn flush<F: Float>(processor: &mut server::Processor<F>, out: &mut Output) -> bool {
    if processor.flush().is_err() {
        return false;
    }
    // A flush that does not come back in time is taken up by the next block.
    let back = processor.recv_deadline(Instant::now() + FLUSH_TIMEOUT, &mut [], out);
    out.clear();
    back.is_ok()
}

/// How many flushes, or blocks, carry the values the plugin of `controller` was set and does not
/// have: one carries only so many.
fn flushes_needed(controller: &Controller, capacity: &Capacity) -> usize {
    let per_flush = capacity.param_changes.get() as usize;
    controller.pending().len().div_ceil(per_flush)
}

/// Gives the plugin what was set, with `flushes` flushes, before `processor` plays a block.
fn deliver_values<F: Float>(processor: &mut Processor<F>, out: &mut Output, flushes: usize) {
    for _ in 0..flushes {
        let is_back = match processor {
            PluginProcessor::InGraphSamples(processor) => flush(processor, out),
            PluginProcessor::Converted(converted) => flush(&mut converted.processor, out),
        };
        // One that fails leaves the values for the next block.
        if !is_back {
            break;
        }
    }
}

/// The background work of one plugin in a server.
struct PluginWork<F: Float> {
    shared: Arc<SharedPlugin<Processor<F>>>,
    shared_with_work: Arc<SharedWithWork>,
    reports: Reports,
    /// The reports wake the work.
    is_listening: bool,
    unhandled_reports: VecDeque<Report>,
    follower: ValueFollower,
    /// The values asked for, when, and whether the app is to be told that they were read.
    values_request: Option<(ValueMark, Asked, bool)>,
    /// Whether the plugin said it changed values since they were last asked for.
    has_changed: bool,
    must_read_values: bool,
    /// Where a flush puts what the plugin writes, which nobody hears.
    flush_output: Output,
    config: HostedConfig,
}

/// Gives the plugin the written values its blocks do not take: those of parameters that take no
/// automation, and with `is_all` every one, for while no block runs and before a save.
///
/// Those of `driven` are left to their node: set alone, a value would take the signal's place.
fn give_written_values<P>(
    shared: &SharedPlugin<P>,
    controller: &mut Controller,
    is_all: bool,
    driven: &[usize],
) {
    let cells = &shared.cells;
    if shared.is_restoring.load(Ordering::Acquire) {
        return;
    }
    if is_all {
        cells.give_all_again();
    }
    if !cells.has_writes() {
        return;
    }
    cells.writes.lock().drain(|index, value| {
        let parameter = &cells.parameters[index];
        match parameter.write_route {
            _ if driven.contains(&index) => return false,
            WriteRoute::IntoBlock if !is_all => return false,
            WriteRoute::NotTaken => return true,
            WriteRoute::IntoBlock | WriteRoute::ByController => {}
        }
        // It fails only if the server has ended, or the plugin takes none after all.
        let _ = controller.set(parameter.id, Normalized::clamped(value));
        true
    });
}

/// Gives the controller what a plugin is to have before something else changes its values,
/// which is newer.
fn give_before_change<P>(shared: &SharedPlugin<P>, controller: &mut Controller) {
    give_written_values(
        shared,
        controller,
        true,
        &shared.cells_under_control_inputs(),
    );
}

/// The saved value of a plugin whose server has ended.
fn save_of_ended<F: Float>(
    shared: &SharedPlugin<Processor<F>>,
    shared_with_work: &SharedWithWork,
    path: Option<PathBuf>,
) -> SavedPlugin {
    let last_known_state = shared_with_work.last_known_state.lock().clone();
    SavedPlugin {
        path,
        state: last_known_state.state,
        is_bypassed: Some(
            shared
                .cells
                .bypass_value()
                .unwrap_or(last_known_state.is_bypassed),
        ),
        has_current_state: false,
        ..shared.saved_without_state()
    }
}

/// Asks the plugin for its state, with what was written before it in it.
fn ask_to_save<F: Float>(
    shared: &Arc<SharedPlugin<Processor<F>>>,
    shared_with_work: &Arc<SharedWithWork>,
    controller: &mut Controller,
    path: Option<PathBuf>,
) -> Reply<SavedPlugin> {
    // The state has what was set and has not reached the plugin.
    give_before_change(shared, controller);
    // What a block still has of the bypass, the plugin does not say yet.
    let bypass_written = shared.cells.bypass_on_its_way();
    let saved = SavedPlugin {
        path: path.clone(),
        ..shared.saved_without_state()
    };
    let state = controller.save(StatePurpose::Project);
    let is_bypassed = controller.is_bypassed();
    let (shared, shared_with_work) = (Arc::clone(shared), Arc::clone(shared_with_work));
    let mut saving = Box::pin(async move {
        let state = match state.await {
            Ok(state) => state,
            Err(error) if error.kind() == ErrorKind::Gone => {
                return Ok(save_of_ended(&shared, &shared_with_work, path));
            }
            Err(error) => return Err(error),
        };
        let was_bypassed = shared_with_work.last_known_state.lock().is_bypassed;
        let is_bypassed = is_bypassed.await.unwrap_or_else(|error| {
            // One that cannot be bypassed is not, and else what the app last said holds.
            error.kind() != ErrorKind::Unsupported && was_bypassed
        });
        let is_bypassed = bypass_written.unwrap_or(is_bypassed);
        *shared_with_work.last_known_state.lock() = LastKnownState {
            state: Some(state.clone()),
            is_bypassed,
        };
        Ok(SavedPlugin {
            state: Some(state),
            is_bypassed: Some(is_bypassed),
            ..saved
        })
    });
    hosting::from_poll(move |cx| saving.as_mut().poll(cx))
}

/// Waits for `future` on this thread.
fn block_on<T>(future: impl Future<Output = T>) -> T {
    struct ThreadWaker(thread::Thread);
    impl Wake for ThreadWaker {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(answer) = future.as_mut().poll(&mut cx) {
            return answer;
        }
        thread::park();
    }
}

impl<F: Float> PluginWork<F> {
    fn push_event(&self, event: PluginEvent) {
        self.shared_with_work.events.push(event);
    }

    /// Whether no node has the plugin, so that nothing but the work gives it anything.
    fn is_unplayed(&self) -> bool {
        let version = &self.shared.ports_and_latency_version;
        !self.shared.rights.has_node(version.load(Ordering::Acquire))
    }

    /// Whether the controller was set values that the plugin has not received.
    fn has_pending_values(&self) -> bool {
        match &*self.shared_with_work.controller.lock() {
            ControllerSlot::Here(controller) => !controller.pending().is_empty(),
            ControllerSlot::Restarting(_) | ControllerSlot::Gone => false,
        }
    }

    /// Whether something waits to get to the plugin, or for its answer.
    fn has_pending_work(&self) -> bool {
        let is_gone = matches!(
            *self.shared_with_work.controller.lock(),
            ControllerSlot::Gone
        );
        let is_woken = self.shared.is_work_woken.load(Ordering::Acquire);
        let has_writes = self.shared.cells.has_writes() || self.has_pending_values();
        let is_unread = self.must_read_values || !self.follower.values_to_read.is_empty();
        !is_gone && (has_writes || is_unread || (is_woken && self.is_unplayed()))
    }

    fn handle_report(&mut self, report: Report) {
        match report {
            Report::Notice(notice) => {
                let (event, action) = ValueFollower::take_notice(&self.shared, notice);
                if let Some(event) = event {
                    self.push_event(event);
                }
                match action {
                    NoticeAction::Restart => {
                        if let Err(error) = self.restart(PortChange::Unchanged) {
                            self.push_event(PluginEvent::Failed(error));
                        }
                    }
                    NoticeAction::FollowEdit(id, value) => {
                        self.follower.follow_edit(&self.shared, id, value);
                    }
                    NoticeAction::ReadValues => {
                        self.must_read_values = true;
                        self.has_changed = true;
                    }
                    NoticeAction::Nothing => {}
                }
            }
            Report::ValuesRead { at, values } => {
                if let Some((_, asked, is_told)) =
                    self.values_request.take_if(|request| request.0 == at)
                {
                    let newer_writes = self.follower.follow_values(&self.shared, &values, &asked);
                    // What is read again for a value on its way is nothing the app is told.
                    if is_told {
                        self.push_event(PluginEvent::ValuesRead { newer_writes });
                    }
                }
            }
            Report::Lost(_) => self.must_read_values = true,
            Report::Ended(exit) => {
                // Calls wait for a restart alone, which this is not in: the work is here.
                *self.shared_with_work.controller.lock() = ControllerSlot::Gone;
                let processor = self.take_processor(Absence::Ended);
                drop(processor);
                let reason = format!("the plugin's server ended: {exit:?}");
                self.shared.end(ErrorKind::Gone, reason);
                self.values_request = None;
                self.push_event(PluginEvent::Ended(exit));
            }
            _ => {}
        }
    }

    /// Takes the processor from the nodes, waiting for the block that has it.
    fn take_processor(&self, absence: Absence) -> Option<Processor<F>> {
        self.shared.lent_plugin.lock().take_processor(absence)
    }

    /// Takes the controller for a new activation: calls wait from here on.
    fn take_controller(&self) -> ControllerSlot {
        std::mem::replace(
            &mut *self.shared_with_work.controller.lock(),
            ControllerSlot::Restarting(Vec::new()),
        )
    }

    /// Gives the controller back, or says there is none, and answers the calls that waited.
    fn put_controller(&self, mut controller: Option<Controller>) {
        let mut slot = self.shared_with_work.controller.lock();
        let calls = match std::mem::replace(&mut *slot, ControllerSlot::Gone) {
            ControllerSlot::Restarting(calls) => calls,
            ControllerSlot::Here(_) | ControllerSlot::Gone => Vec::new(),
        };
        if self.shared_with_work.is_closed.load(Ordering::Acquire) {
            // Dropped while it restarted: the calls fail as they are dropped.
            return;
        }
        if let Some(controller) = controller.as_mut() {
            *self.shared_with_work.activation_answers.lock() = ActivationAnswers::new(controller);
        }
        let answers: Vec<_> = calls
            .into_iter()
            .map(|call| call(controller.as_mut()))
            .collect();
        *slot = controller.map_or(ControllerSlot::Gone, ControllerSlot::Here);
        drop(slot);
        answers.into_iter().for_each(|answer| answer());
    }

    /// Gives the nodes the processor of a new activation.
    ///
    /// Returns the controller, or `None` where the plugin was dropped meanwhile and is closed.
    ///
    /// The plugin has every value the app holds before a node plays it: a block takes what was
    /// written only if it gets the cells' lock, and only so many values.
    fn install(&mut self, activated: NewActivation<F>, is_bypassed: bool) -> Option<Controller> {
        let NewActivation {
            mut controller,
            mut processor,
            setup,
            port_configs,
        } = activated;
        let description = ActivatedPlugin {
            port_configs,
            is_converted: matches!(processor, PluginProcessor::Converted(_)),
            ports_and_latency_version: 0,
            format: controller.plugin_id().format(),
            activation: controller.activation().clone(),
            accepts: processor.accepts().clone(),
            setup,
        };
        self.shared
            .cells
            .set_bypass_param(controller.bypass_param());
        give_written_values(&self.shared, &mut controller, true, &[]);
        // One with a bypass parameter was given it with its value. A plugin that cannot be
        // bypassed plays.
        if is_bypassed && controller.bypass_param().is_none() {
            let _ = controller.set_bypass(true).wait();
        }
        let flushes = flushes_needed(&controller, &self.config.capacity);
        deliver_values(&mut processor, &mut self.flush_output, flushes);
        match self
            .shared
            .install_processor(processor, &self.config, description)
        {
            Ok(event) => {
                self.push_event(event);
                Some(controller)
            }
            Err(processor) => {
                close(controller, processor);
                None
            }
        }
    }

    /// Deactivates the plugin and activates it again, for `change`.
    fn restart(&mut self, change: PortChange) -> Result<(), Error> {
        let controller = match self.take_controller() {
            ControllerSlot::Here(controller) => controller,
            other => {
                *self.shared_with_work.controller.lock() = other;
                return Err(gone_error("restart"));
            }
        };
        let Some(processor) = self.take_processor(Absence::Restarting) else {
            self.put_controller(Some(controller));
            return Err(gone_error("restart"));
        };
        let deactivated = match deactivate(controller, processor) {
            Ok(deactivated) => deactivated,
            Err((kept, error)) => {
                let controller = kept.map(|kept| {
                    let (controller, processor) = *kept;
                    self.shared.lent_plugin.lock().processor = Some(processor);
                    controller
                });
                if controller.is_none() {
                    self.shared.end(error.kind(), error.to_string());
                }
                self.put_controller(controller);
                return Err(error);
            }
        };
        let before = self.shared.port_choice.lock().clone();
        let current = self.shared.description.lock().port_configs.current;
        let first_choice = change.choice_to_try(&before);
        let second_choice = change.choice_if_refused(&before, current);
        let activated = block_on(activate_or_fall_back::<F>(
            deactivated.plugin,
            &self.config,
            &first_choice,
            &second_choice,
        ));
        let (mut activated, refused) = match activated {
            Ok(activated) => activated,
            Err(error) => {
                self.shared.end(error.kind(), error.to_string());
                self.put_controller(None);
                return Err(error);
            }
        };
        for (id, value) in deactivated.pending {
            // One the plugin no longer has is left out.
            let _ = activated.controller.set(id, value);
        }
        if refused.is_none() {
            *self.shared.port_choice.lock() = change.choice_once_changed(before);
        }
        // The answer to a question of the plugin as it was does not come.
        self.values_request = None;
        let controller = self.install(activated, false);
        self.put_controller(controller);
        self.must_read_values = true;
        refused.map_or(Ok(()), Err)
    }

    /// Gives the plugin the written values its blocks do not take: those of parameters that take
    /// no automation, and with `is_all` every one, for while no block runs.
    fn set_written_values(&mut self, is_all: bool) {
        let driven = self.shared.cells_under_control_inputs();
        let mut slot = self.shared_with_work.controller.lock();
        if let Some(controller) = slot.controller_here() {
            give_written_values(&self.shared, controller, is_all, &driven);
        }
    }

    /// Has the plugin take what it was set, with no block: for while no node has it.
    fn flush_unplayed(&mut self) {
        self.set_written_values(true);
        // Taken out, so that no lock is held while the plugin answers.
        let processor = {
            let mut lent = self.shared.lent_plugin.lock();
            lent.processor
                .is_some()
                .then(|| lent.take_processor(Absence::Flushing))
                .flatten()
        };
        let Some(mut processor) = processor else {
            return;
        };
        self.shared.is_work_woken.store(false, Ordering::Release);
        match &mut processor {
            PluginProcessor::InGraphSamples(processor) => {
                flush(processor, &mut self.flush_output);
            }
            PluginProcessor::Converted(converted) => {
                flush(&mut converted.processor, &mut self.flush_output);
            }
        }
        let mut lent = self.shared.lent_plugin.lock();
        // The plugin may have been dropped meanwhile: then the processor is, here.
        if !self.shared.is_closed.load(Ordering::Acquire) {
            lent.processor = Some(processor);
        }
    }

    fn request_values(&mut self) {
        if self.values_request.is_some() {
            return;
        }
        let blocks = self.shared.blocks_run.load(Ordering::Acquire);
        let now = (self.shared.cells.writes.lock().stamp(), blocks);
        if !(self.must_read_values || self.follower.is_read_due(now)) {
            return;
        }
        if let Some(controller) = self.shared_with_work.controller.lock().controller_here() {
            let question = if std::mem::take(&mut self.has_changed) {
                Question::Change
            } else {
                Question::Read
            };
            let asked = self.shared.cells.ask(question);
            if let Ok(mark) = controller.read_values() {
                self.values_request = Some((mark, asked, self.must_read_values));
                self.must_read_values = false;
            }
        }
    }

    fn path(&self) -> Option<PathBuf> {
        self.shared_with_work.path.clone()
    }

    fn save(&mut self) -> Result<SavedPlugin, Error> {
        let saving = {
            let mut slot = self.shared_with_work.controller.lock();
            match &mut *slot {
                ControllerSlot::Here(controller) => ask_to_save(
                    &self.shared,
                    &self.shared_with_work,
                    controller,
                    self.path(),
                ),
                ControllerSlot::Restarting(_) => return Err(gone_error("save")),
                ControllerSlot::Gone => Reply::ready(Ok(save_of_ended(
                    &self.shared,
                    &self.shared_with_work,
                    self.path(),
                ))),
            }
        };
        saving.wait()
    }

    /// Makes the restore `number`. However it fails, the writes before its call have been
    /// forgotten and part of the state may have been taken: every value is written.
    fn restore(&mut self, saved: &SavedPlugin, number: u64) -> Result<NewerWrites, Error> {
        self.drop_values_request();
        let mut held = None;
        let restored = self.restore_steps(saved, number, &mut held);
        if restored.is_err() {
            let cells = &self.shared.cells;
            let mut writes = cells.writes.lock();
            if self.shared_with_work.restores.lock().count == number {
                cells.give_every_value_again(&mut writes);
            } else {
                // The later restore is to replace them; until it does, the cells follow the
                // plugin.
                self.must_read_values = true;
            }
        }
        match held {
            Some(processor) => self.return_processor_to_nodes(processor),
            None => self.shared.wake_node_and_work(),
        }
        restored
    }

    /// Has the answer to a question asked before now go unheard, as what comes replaces the
    /// values. Where the app is to be told of them, they are asked for again.
    fn drop_values_request(&mut self) {
        if let Some((_, _, is_told)) = self.values_request.take() {
            self.must_read_values |= is_told;
        }
    }

    fn restore_steps(
        &mut self,
        saved: &SavedPlugin,
        number: u64,
        held: &mut Option<Processor<F>>,
    ) -> Result<NewerWrites, Error> {
        let before = self.shared.description.lock().clone();
        let settings = &saved.settings;
        let config = settings.port_config;
        let config = config.filter(|&id| before.port_configs.current != Some(id));
        let layout = settings.layout.clone();
        let layout = layout.filter(|layout| before.activation.layout() != layout);
        if config.is_some() || layout.is_some() {
            self.restart(PortChange::Saved {
                config: settings.port_config,
                layout: settings.layout.clone(),
            })?;
        }
        // No node plays it until it has the state and what goes over it.
        *held = self.take_processor(Absence::Restoring);
        self.restore_without_nodes(saved, number)
    }

    /// Gives the plugin the state, the bypass and the values of `saved`, while no node has it.
    fn restore_without_nodes(
        &mut self,
        saved: &SavedPlugin,
        number: u64,
    ) -> Result<NewerWrites, Error> {
        // No block gives a written value from here until the state is taken.
        self.shared.is_restoring.store(true, Ordering::Release);
        let newer = self.keep_newer_writes();
        // No block has the plugin, and what the others had is replaced.
        self.shared.cells.forget_blocks();
        let mut newer_writes = match &saved.state {
            Some(state) => self.restore_state(state)?,
            None => {
                self.shared.is_restoring.store(false, Ordering::Release);
                NewerWrites::default()
            }
        };
        newer_writes.ids.extend(newer);
        newer_writes.ids.sort_unstable();
        newer_writes.ids.dedup();
        // A bypass set since the restore was asked for is newer than the saved one.
        let is_bypass_newer = self.shared.cells.bypass_index().is_some_and(|index| {
            let id = self.shared.cells.parameters[index].id;
            newer_writes.contains(id) || self.shared.cells.writes.lock().is_written(index)
        });
        for (id, value) in saved.values_over_state() {
            if let Some(index) = self.shared.cells.find_index(id)
                && !newer_writes.contains(id)
                && !self.shared.cells.writes.lock().is_written(index)
            {
                self.give_over_state(index, value, number)?;
            }
        }
        // After every value: that of its bypass parameter may be from before it was bypassed.
        if let Some(is_bypassed) = saved.is_bypassed
            && !is_bypass_newer
        {
            let value = if is_bypassed {
                Normalized::MAX
            } else {
                Normalized::MIN
            };
            if let Some(index) = self.shared.cells.bypass_index() {
                self.give_over_state(index, value, number)?;
            } else {
                let bypassing = {
                    let mut slot = self.shared_with_work.controller.lock();
                    let controller = slot
                        .controller_here()
                        .ok_or_else(|| gone_error("restore"))?;
                    controller.set_bypass(is_bypassed)
                };
                skip_unsupported(bypassing.wait())?;
            }
            self.shared_with_work.last_known_state.lock().is_bypassed = is_bypassed;
        }
        Ok(newer_writes)
    }

    /// Gives the plugin the value of the cell `index` that the restore `number` has beside its
    /// state. Where a later restore has been asked for it is not written: a write would be kept
    /// over that one's state.
    fn give_over_state(
        &mut self,
        index: usize,
        value: Normalized,
        number: u64,
    ) -> Result<(), Error> {
        let cells = &self.shared.cells;
        {
            let writes = cells.writes.lock();
            if self.shared_with_work.restores.lock().count == number {
                cells.cell(index).store(value);
                return Ok(());
            }
            if writes.is_written(index) {
                return Ok(());
            }
        }
        {
            let mut slot = self.shared_with_work.controller.lock();
            let controller = slot
                .controller_here()
                .ok_or_else(|| gone_error("restore"))?;
            skip_unsupported(controller.set(cells.parameters[index].id, value).map(drop))?;
        }
        let mut writes = cells.writes.lock();
        let since = writes.stamp();
        // Not a write; a cell written meanwhile keeps the app's.
        writes.follow(index, value.get(), since);
        Ok(())
    }

    /// Has the values set since the latest restore was asked for given to the plugin again, and
    /// returns their parameters: a block may have taken one, and a state is about to replace it.
    fn keep_newer_writes(&self) -> Vec<ParamId> {
        let cells = &self.shared.cells;
        let mut writes = cells.writes.lock();
        let Some(since) = self.shared_with_work.restores.lock().since else {
            return Vec::new();
        };
        let mut newer = Vec::new();
        for (index, parameter) in cells.parameters.iter().enumerate() {
            if parameter.write_route != WriteRoute::NotTaken
                && !writes.follow(index, cells.cell(index).load().get(), since)
            {
                writes.resend(index);
                newer.push(parameter.id);
            }
        }
        newer
    }

    /// Returns to the nodes the processor taken from them for a restore, once the plugin has every
    /// value the app holds.
    fn return_processor_to_nodes(&mut self, mut processor: Processor<F>) {
        let mut flushes = 0;
        // Not held over the flushes, for the app's calls take this lock.
        if let Some(controller) = self.shared_with_work.controller.lock().controller_here() {
            give_written_values(&self.shared, controller, true, &[]);
            flushes = flushes_needed(controller, &self.config.capacity);
        }
        deliver_values(&mut processor, &mut self.flush_output, flushes);
        let mut lent = self.shared.lent_plugin.lock();
        // The plugin may have been dropped meanwhile: then the processor is, here.
        if !self.shared.is_closed.load(Ordering::Acquire) {
            lent.processor = Some(processor);
        }
        drop(lent);
        self.shared.wake_node_and_work();
    }

    fn restore_state(&mut self, state: &State) -> Result<NewerWrites, Error> {
        let shared = Arc::clone(&self.shared);
        let shared_with_work = Arc::clone(&self.shared_with_work);
        let restoring = {
            let mut slot = shared_with_work.controller.lock();
            let Some(controller) = slot.controller_here() else {
                shared.is_restoring.store(false, Ordering::Release);
                return Err(gone_error("restore"));
            };
            controller.restore(state, StatePurpose::Project)
        };
        let restored = restoring.wait().and_then(|_| {
            let mut slot = shared_with_work.controller.lock();
            let controller = slot
                .controller_here()
                .ok_or_else(|| gone_error("restore"))?;
            // Writes from here on are the app's, and newer than what is read.
            let asked = shared.cells.ask(Question::Restore);
            Ok((controller.read_values()?, asked))
        });
        if restored.is_ok() {
            self.shared_with_work.last_known_state.lock().state = Some(state.clone());
        }
        let kept = restored.and_then(|(mark, asked)| {
            let values = loop {
                let report = block_on(poll_fn(|cx| Pin::new(&mut self.reports).poll_next(cx)));
                match report {
                    Some(Report::ValuesRead { at, values }) if at == mark => break values,
                    Some(Report::Ended(exit)) => {
                        self.unhandled_reports.push_back(Report::Ended(exit));
                        return Err(gone_error("restore"));
                    }
                    None => return Err(gone_error("restore")),
                    Some(report) => self.unhandled_reports.push_back(report),
                }
            };
            let newer_writes = self.follower.follow_values(&shared, &values, &asked);
            Ok(newer_writes)
        });
        shared.is_restoring.store(false, Ordering::Release);
        shared.plugin_change_count.fetch_add(1, Ordering::AcqRel);
        shared.wake_node_and_work();
        kept
    }

    fn reload(&mut self, loading: Reply<LoadedInServer>) -> Result<(), Error> {
        // The state it has now, or had last if its server has ended. The old instance takes
        // what is written until the new one is there.
        let since = self.shared.cells.writes.lock().stamp();
        let restores_before = self.shared_with_work.restores.lock().count;
        let saved = self.save()?;
        let state = saved.state.clone();
        let (server, mut plugin, reports) = loading.wait()?;
        let source = plugin.source().clone();
        if let Some(state) = &state {
            let restoring = plugin.restore(state, StatePurpose::Project);
            restoring
                .wait()
                .map_err(|error| error.with_plugin(&source))?;
        }
        let choice = self.shared.port_choice.lock().clone();
        let default = PortChoice::default();
        let activating = activate_or_fall_back::<F>(plugin, &self.config, &choice, &default);
        let (mut activated, _) =
            block_on(activating).map_err(|error| error.with_plugin(&source))?;
        set_pending_values(&mut activated.controller, state.as_ref());
        let old_processor = self.take_processor(Absence::Restarting);
        if let (ControllerSlot::Here(old), Some(processor)) =
            (self.take_controller(), old_processor)
        {
            close(old, processor);
        }
        // After the old plugin is closed, so that a server it was alone in ends after it.
        let old_server = self.shared_with_work.server.lock().replace(server);
        drop(old_server);
        self.reports = reports;
        self.is_listening = false;
        self.drop_values_request();
        let restores = Arc::clone(&self.shared_with_work);
        self.shared.cells.write_over_state(&saved, since, || {
            restores.restores.lock().count != restores_before
        });
        self.follower.read_again(self.shared.cells.len());
        let controller = self.install(activated, saved.is_bypassed == Some(true));
        self.put_controller(controller);
        Ok(())
    }

    /// Says that a change is made, before its reply, so that a save after it asks the plugin.
    fn finish_change(&self) {
        let unfinished = &self.shared_with_work.unfinished_changes;
        unfinished.fetch_sub(1, Ordering::AcqRel);
    }

    fn handle_request(&mut self, request: WorkRequest) {
        match request {
            WorkRequest::Save(reply_sender) => reply_sender.send(self.save()),
            WorkRequest::Restore(saved, number, reply_sender) => {
                let restored = self.restore(&saved, number);
                self.finish_change();
                reply_sender.send(restored);
            }
            WorkRequest::Reload(loading, reply_sender) => {
                let reloaded = self.reload(loading);
                self.finish_change();
                reply_sender.send(reloaded);
            }
            WorkRequest::ChangePorts(change, reply_sender) => {
                let changed = self.restart(change);
                self.finish_change();
                reply_sender.send(changed);
            }
        }
    }
}

/// The queue was closed, as when its graph is dropped, or the plugin was: no more events come,
/// and what was asked of the work is answered with an error.
impl<F: Float> Drop for PluginWork<F> {
    fn drop(&mut self) {
        let unmade = self.shared_with_work.requests.lock().take();
        let latest = self.shared_with_work.restores.lock().count;
        let is_latest_unmade = unmade.iter().flatten().any(
            |request| matches!(request, WorkRequest::Restore(_, number, _) if *number == latest),
        );
        // As any restore that fails: its call forgot what was written before it.
        if is_latest_unmade {
            let cells = &self.shared.cells;
            cells.give_every_value_again(&mut cells.writes.lock());
        }
        self.shared_with_work.events.close();
    }
}

impl<F: Float> BackgroundWork for PluginWork<F> {
    fn due(&mut self, cx: &mut WorkContext<'_>) -> Due {
        if self.shared_with_work.is_closed.load(Ordering::Acquire) {
            return Due::Done;
        }
        if !std::mem::replace(&mut self.is_listening, true) {
            self.reports.set_notifier(cx.notifier().clone());
        }
        if self.unhandled_reports.is_empty()
            && let Some(report) = self.reports.try_next()
        {
            self.unhandled_reports.push_back(report);
        }
        let requests = self.shared_with_work.requests.lock();
        let is_asked = requests
            .as_ref()
            .is_some_and(|requests| !requests.is_empty());
        drop(requests);
        if !self.unhandled_reports.is_empty() || is_asked {
            return Due::Now {
                time_left: Seconds::new(0.1),
            };
        }
        let wait = if self.has_pending_work() {
            WAIT_WHILE_PENDING
        } else {
            WAIT_WHILE_IDLE
        };
        Due::After {
            wait,
            time_left: None,
        }
    }

    fn step(&mut self, _: &mut WorkContext<'_>) -> Result<(), WorkError> {
        loop {
            let report = self
                .unhandled_reports
                .pop_front()
                .or_else(|| self.reports.try_next());
            let Some(report) = report else { break };
            self.handle_report(report);
        }
        loop {
            let mut requests = self.shared_with_work.requests.lock();
            let request = requests.as_mut().and_then(VecDeque::pop_front);
            drop(requests);
            let Some(request) = request else { break };
            self.handle_request(request);
        }
        for key in self.shared.silenced.take() {
            self.push_event(PluginEvent::NodeSilenced { key });
        }
        self.set_written_values(false);
        let is_woken = self.shared.is_work_woken.load(Ordering::Acquire);
        if (self.shared.cells.has_writes() || is_woken || self.has_pending_values())
            && !self.shared.is_restoring.load(Ordering::Acquire)
            && self.is_unplayed()
        {
            self.flush_unplayed();
        }
        self.request_values();
        Ok(())
    }
}
