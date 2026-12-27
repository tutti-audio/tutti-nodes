//! A plugin in the app's own process: loading it, what you ask of it, and what it asks of you.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use tutti_buffers::Float;
use tutti_param::{ParamId, Stamp};
use tutti_plugin::in_process::{Controller, Editor, Plugin, Processor, then_on_this_thread};
use tutti_plugin::{
    Error, ErrorKind, Host, Layout, MainThreadMarker, NoteName, PluginSource, PresetLocation,
    ProcessMode, ProgramList, Setup, State, StatePurpose, TrackInfo,
};
use tutti_plugin_types::{ParamInfo, Reply};
use tutti_units::{Losses, Normalized};

use crate::events::{MAX_EVENTS, NewerWrites, PluginEvent};
use crate::follow::{NoticeAction, ValueFollower};
use crate::hosting::InProcess;
use crate::losses::PluginLosses;
use crate::params::{ParamCells, WriteRoute};
use crate::plugin::{HostedConfig, HostedPlugin, shared_plugin, write_route};
use crate::shared_plugin::{ActivatedPlugin, SharedPlugin};

/// What is kept of a plugin in your process, on its main thread.
struct LocalPlugin {
    /// `None` once the plugin is closed, or could not be activated again.
    controller: Option<Controller>,
    events: VecDeque<PluginEvent>,
    follower: ValueFollower,
    /// The stamp of the values that had gone to the plugin when it was last asked for notices.
    sent_stamp_before: Stamp,
    /// The blocks that had run then.
    blocks: u64,
}

/// What a `HostedPlugin` in your process keeps beside what its nodes borrow.
pub struct InProcessData {
    local: Rc<RefCell<LocalPlugin>>,
    source: PluginSource,
    host: Host,
}

impl std::fmt::Debug for InProcessData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InProcessData").finish_non_exhaustive()
    }
}

impl InProcessData {
    pub(crate) fn close<F: Float>(&mut self, processor: Option<Processor<F>>) {
        if let Some(controller) = self.local.borrow_mut().controller.take() {
            match processor {
                Some(processor) => drop(controller.close(processor)),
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

/// The plugin, activated as `config` says.
fn activate_plugin<F: Float>(
    mut plugin: Plugin,
    config: &HostedConfig,
) -> Result<(Controller, Processor<F>, Setup), Error> {
    let ports = plugin.ports()?;
    let setup = config.setup(Layout::default_for(&ports));
    let (controller, processor) = plugin
        .activate::<F>(setup.clone())
        .map_err(|failed| failed.into_parts().1)?;
    Ok((controller, processor, setup))
}

fn describe<F: Float>(
    controller: &Controller,
    processor: &Processor<F>,
    setup: Setup,
) -> ActivatedPlugin {
    ActivatedPlugin {
        format: controller.plugin_id().format(),
        activation: controller.activation().clone(),
        accepts: processor.accepts().clone(),
        setup,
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
    mut plugin: Plugin,
    source: PluginSource,
    host: Host,
    mut config: HostedConfig,
) -> Result<HostedPlugin<F, InProcess>, Error> {
    let state = config.state.take();
    if let Some(state) = &state {
        plugin.restore(state, StatePurpose::Project)?;
    }
    let infos = plugin.params()?;
    let (mut controller, processor, setup) = activate_plugin::<F>(plugin, &config)?;
    set_pending_values(&mut controller, state.as_ref());
    let cells = Arc::new(parameter_cells(&mut controller, &processor, &infos));
    let description = describe(&controller, &processor, setup);
    let shared = shared_plugin(processor, &config, description, cells, PluginLosses::new());
    let sent_stamp_before = shared.cells.write_reader.lock().sent_stamp;
    let local = LocalPlugin {
        controller: Some(controller),
        events: VecDeque::new(),
        follower: ValueFollower::default(),
        sent_stamp_before,
        blocks: 0,
    };
    let hosting_data = InProcessData {
        local: Rc::new(RefCell::new(local)),
        source,
        host,
    };
    Ok(HostedPlugin {
        shared,
        config,
        hosting_data,
    })
}

/// The value the plugin has of each parameter.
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
        if self.events.len() == MAX_EVENTS {
            self.events.pop_front();
            shared.counters.events.add(Losses::lost(1));
        }
        self.events.push_back(event);
    }

    /// Reads every value of the plugin into the cells.
    fn read_values_into_cells<F: Float>(&mut self, shared: &SharedPlugin<Processor<F>>) {
        let Some(controller) = self.controller.as_mut() else {
            return;
        };
        let values = read_all_values(shared, controller);
        let since = shared.cells.write_reader.lock().sent_stamp;
        let event = self.follower.follow_values(shared, &values, since);
        self.push(shared, event);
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
        if shared.is_restoring.load(Ordering::Acquire) || !cells.has_writes() {
            return;
        }
        let Some(controller) = self.controller.as_mut() else {
            return;
        };
        let mut reader = cells.write_reader.lock();
        let mut has_left = false;
        reader.writes.drain(|index, value| {
            let parameter = &cells.parameters[index];
            match parameter.write_route {
                WriteRoute::IntoBlock if !is_at_rest => {
                    has_left = true;
                    return false;
                }
                WriteRoute::NotTaken => return true,
                WriteRoute::IntoBlock | WriteRoute::ByController => {}
            }
            // It fails only if the plugin takes none after all.
            let _ = controller.set(parameter.id, Normalized::clamped(value));
            true
        });
        // The stamp is of all that was written: only if nothing was left.
        if !has_left {
            reader.sent_stamp = reader.writes.stamp();
        }
    }

    /// Deactivates the plugin and activates it again, as it asked.
    fn restart<F: Float>(&mut self, shared: &SharedPlugin<Processor<F>>, config: &HostedConfig) {
        let Some(controller) = self.controller.take() else {
            return;
        };
        let Some(processor) = shared.lent.lock().processor.take() else {
            self.controller = Some(controller);
            return;
        };
        let deactivated = match controller.deactivate(processor) {
            Ok(deactivated) => deactivated,
            Err(failed) => {
                let ((controller, processor), error) = failed.into_parts();
                self.controller = Some(controller);
                shared.lent.lock().processor = Some(processor);
                self.push(shared, PluginEvent::Failed(error));
                return;
            }
        };
        let pending = deactivated.pending;
        match activate_plugin::<F>(deactivated.plugin, config) {
            Ok((mut controller, processor, setup)) => {
                for (id, value) in pending {
                    let _ = controller.set(id, value);
                }
                let description = describe(&controller, &processor, setup);
                self.controller = Some(controller);
                self.install(shared, config, processor, description);
                self.read_values_into_cells(shared);
            }
            Err(error) => self.push(shared, PluginEvent::Failed(error)),
        }
    }

    /// Gives the nodes the processor of a new activation.
    fn install<F: Float>(
        &mut self,
        shared: &SharedPlugin<Processor<F>>,
        config: &HostedConfig,
        processor: Processor<F>,
        description: ActivatedPlugin,
    ) {
        let event = shared.install_processor(processor, config, description);
        self.push(shared, event);
    }
}

impl<F: Float> HostedPlugin<F, InProcess> {
    /// Loads the plugin `source` names into your own process, ready to play. Call
    /// [`try_next_event`](Self::try_next_event) now and then from here on.
    ///
    /// The reply is answered on this thread, the main thread: look at it with
    /// [`try_recv`](Reply::try_recv) from your run loop, or await it there.
    ///
    /// # Errors
    ///
    /// Those of loading and activating a plugin.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_nodes_plugin::{HostedConfig, HostedPlugin, InProcess};
    /// use tutti_nodes_plugin::tutti_graph_node::RenderConfig;
    /// use tutti_nodes_plugin::tutti_plugin::{Host, MainThreadMarker};
    ///
    /// fn load() -> Result<(), Box<dyn std::error::Error>> {
    ///     let main = MainThreadMarker::new().ok_or("not on the main thread")?;
    ///     let config = HostedConfig::new(&RenderConfig::default());
    ///     let host = Host::new("my app", "1.0");
    ///     let reply = HostedPlugin::<f32, InProcess>::load_in_process("Synth.clap", &host, config, main);
    ///     let mut plugin = reply.recv()?;
    ///     while let Some(event) = plugin.try_next_event() {
    ///         println!("{event:?}");
    ///     }
    ///     Ok(())
    /// }
    /// ```
    pub fn load_in_process(
        source: impl Into<PluginSource>,
        host: &Host,
        config: HostedConfig,
        main: MainThreadMarker,
    ) -> Reply<Self> {
        let source = source.into();
        let loading = Plugin::load(source.clone(), host, main);
        let host = host.clone();
        then_on_this_thread(loading, move |plugin| {
            build_hosted(plugin?, source, host, config)
        })
    }

    /// Does what the plugin asked for and what it could not do by itself, and returns the next
    /// thing that happened. It never waits. Call it until it returns `None`, many times a second:
    /// for a plugin in your process nothing else does these.
    pub fn try_next_event(&mut self) -> Option<PluginEvent> {
        let shared = Arc::clone(&self.shared);
        let mut local = self.hosting_data.local.borrow_mut();
        if let Some(event) = local.events.pop_front() {
            return Some(event);
        }
        let sent = {
            let mut reader = shared.cells.write_reader.lock();
            reader.processed_stamp = local.sent_stamp_before;
            reader.sent_stamp
        };
        local.sent_stamp_before = sent;
        let notices = local.controller.as_mut().map(Controller::take_notices);
        for notice in notices.into_iter().flatten() {
            let (event, action) = local.follower.take_notice(&shared, notice);
            if let Some(event) = event {
                local.push(&shared, event);
            }
            match action {
                NoticeAction::Restart => local.restart(&shared, &self.config),
                NoticeAction::ReadValues => local.read_values_into_cells(&shared),
                NoticeAction::Nothing => {}
            }
        }
        let to_ask_about: Vec<usize> = local.follower.to_ask_about.iter().copied().collect();
        for index in to_ask_about {
            let id = shared.cells.parameters[index].id;
            let value = local.controller.as_mut().and_then(|c| c.value(id).ok());
            if let Some(value) = value {
                let since = shared.cells.write_reader.lock().processed_stamp;
                local.follower.follow_value(&shared, id, value, since);
            }
        }
        let blocks = shared.blocks_run.load(Ordering::Acquire);
        let is_at_rest = std::mem::replace(&mut local.blocks, blocks) == blocks;
        let is_waiting = shared.cells.has_writes() || shared.is_woken.load(Ordering::Acquire);
        if is_waiting {
            local.set_written_values(&shared, is_at_rest);
        }
        local.events.pop_front()
    }

    /// Returns the plugin's state, to save with your project. What you wrote to its cells before
    /// is in it.
    pub fn save(&self) -> Reply<State> {
        let mut local = self.hosting_data.local.borrow_mut();
        local.set_written_values(&self.shared, true);
        let state = match local.controller.as_mut() {
            Some(controller) => controller.save(StatePurpose::Project),
            None => Err(gone_error("save")),
        };
        Reply::ready(state)
    }

    /// Gives the plugin a saved state, and reads its values into the cells. What you wrote before
    /// is replaced. The reply is answered when it returns, and names no cell then.
    pub fn restore(&self, state: &State) -> Reply<NewerWrites> {
        let shared = &self.shared;
        let mut local = self.hosting_data.local.borrow_mut();
        shared.cells.write_reader.lock().writes.forget_writes();
        let Some(controller) = local.controller.as_mut() else {
            return Reply::ready(Err(gone_error("restore")));
        };
        if let Err(error) = controller.restore(state, StatePurpose::Project) {
            return Reply::ready(Err(error));
        }
        let values = read_all_values(shared, controller);
        let since = shared.cells.write_reader.lock().writes.stamp();
        let event = local.follower.follow_values(shared, &values, since);
        shared.cells.write_reader.lock().processed_stamp = since;
        shared.change_count.fetch_add(1, Ordering::AcqRel);
        shared.wake_node_and_work();
        Reply::ready(Ok(match event {
            PluginEvent::ValuesRead { newer_writes } => newer_writes,
            _ => NewerWrites::default(),
        }))
    }

    /// Loads the plugin again, with the state it has. Use it after
    /// [`PluginEvent::NeedsReload`].
    ///
    /// The plugin's nodes play on, unless it comes back with another latency or other ports.
    pub fn reload(&mut self, main: MainThreadMarker) -> Reply<()> {
        let state = self.save();
        let loading = Plugin::load(
            self.hosting_data.source.clone(),
            &self.hosting_data.host,
            main,
        );
        let (shared, local) = (
            Arc::clone(&self.shared),
            Rc::clone(&self.hosting_data.local),
        );
        let config = self.config.clone();
        then_on_this_thread(loading, move |loaded| {
            let state = state.recv()?;
            let mut plugin = loaded?;
            plugin.restore(&state, StatePurpose::Project)?;
            let (mut controller, processor, setup) = activate_plugin::<F>(plugin, &config)?;
            set_pending_values(&mut controller, Some(&state));
            let description = describe(&controller, &processor, setup);
            let mut local = local.borrow_mut();
            if shared.is_closed.load(Ordering::Acquire) {
                return Err(gone_error("reload"));
            }
            let old_processor = shared.lent.lock().processor.take();
            if let (Some(old), Some(processor)) = (local.controller.take(), old_processor) {
                drop(old.close(processor));
            }
            local.controller = Some(controller);
            {
                let mut reader = shared.cells.write_reader.lock();
                for index in 0..shared.cells.len() {
                    reader.writes.resend(index);
                }
            }
            local.install(&shared, &config, processor, description);
            Ok(())
        })
    }

    /// Loads a second instance of the plugin, with the state and the values of this one, to render
    /// offline: an export needs one while this one plays.
    pub fn try_clone_offline(&self, main: MainThreadMarker) -> Reply<Self> {
        let state = match self.save().recv() {
            Ok(state) => state,
            Err(error) => return Reply::ready(Err(error)),
        };
        let original = self.controls();
        let mut config = self.config.clone().with_state(state);
        config.mode = ProcessMode::Offline;
        let cloning = Self::load_in_process(
            self.hosting_data.source.clone(),
            &self.hosting_data.host,
            config,
            main,
        );
        then_on_this_thread(cloning, move |clone| {
            let clone = clone?;
            let controls = clone.controls();
            for (id, _, value) in original.iter() {
                if let Some(cell) = controls.find_by_id(id) {
                    cell.store(value.load());
                }
            }
            Ok(clone)
        })
    }

    /// Returns the plugin's editor, its window, or `None` if it has none, or while it reloads.
    #[must_use]
    pub fn editor(&mut self) -> Option<Editor<'_>> {
        Rc::get_mut(&mut self.hosting_data.local)?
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
        let mut local = self.hosting_data.local.borrow_mut();
        Reply::ready(match local.controller.as_mut() {
            Some(controller) => ask(controller),
            None => Err(gone_error(call)),
        })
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

    /// Loads a preset. Its values come into the cells as you call
    /// [`try_next_event`](Self::try_next_event).
    pub fn load_preset(&self, location: impl Into<PresetLocation>, key: Option<&str>) -> Reply<()> {
        self.ask_controller("load_preset", |c| c.load_preset(location, key))
    }

    /// Returns the names the plugin gives notes, such as those of its drums.
    pub fn note_names(&self) -> Reply<Vec<NoteName>> {
        self.ask_controller("note_names", Controller::note_names)
    }

    /// Has the plugin pass its input to its output without processing it, or ends that.
    pub fn set_bypass(&self, bypass: bool) -> Reply<()> {
        self.ask_controller("set_bypass", |c| c.set_bypass(bypass))
    }

    /// Returns whether the plugin is bypassed.
    pub fn is_bypassed(&self) -> Reply<bool> {
        self.ask_controller("is_bypassed", Controller::is_bypassed)
    }

    /// Tells the plugin the name, colour and place of its track.
    pub fn set_track(&self, track: &TrackInfo) -> Reply<()> {
        self.ask_controller("set_track", |c| c.set_track(track))
    }
}
