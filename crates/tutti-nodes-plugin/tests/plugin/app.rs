//! The app of the cases: the main thread, and the plugins it loaded.

use arc_lend::Publisher;
use std::any::Any;
use std::collections::HashMap;
use std::fmt;
use std::num::NonZeroU32;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};
use std::{fs, thread};

use libtest_mimic::{Arguments, Trial};
use tutti_buffers::Float;
use tutti_graph_node::{AudioInput, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_plugin::tutti_graph::WorkQueue;
use tutti_nodes_plugin::tutti_plugin::param::ParamId;
use tutti_nodes_plugin::tutti_plugin::server::{RecvTimeoutError, Reply, Server, Timeouts};
use tutti_nodes_plugin::tutti_plugin::{
    Activation, Capacity, ChildProgram, Error, ErrorKind, Format, Host, Layout, MainThreadMarker,
    PluginSource, PortConfig, PortConfigId, ProcessMode, State, StatePurpose, in_process,
};
use tutti_nodes_plugin::tutti_timeline::Transport;
use tutti_nodes_plugin::{
    HostedConfig, HostedPlugin, InProcess, NewerWrites, NodeError, PluginControls, PluginEvent,
    PluginEvents, PluginLosses, PluginNodeConfig,
};
use tutti_param::Param;
use tutti_rt_lock::RwLock;
use tutti_shared_plugin::transcript::{self, Saved};
use tutti_ump::function_block::GroupsSpanned;
use tutti_units::Normalized;

use crate::au;

/// Only a hang runs this out.
pub(crate) const LIMIT: Duration = Duration::from_secs(60);

type Job = Box<dyn FnOnce(&mut Main) + Send>;

/// Whether a case may run while others do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Runs {
    Beside,
    Alone,
}

/// Every case holds this while it runs, one that runs alone for writing. The cases of a process share the main thread
/// and the thread that serves the work queue: a case that stops its server and then needs the main thread to let it go
/// on waits for good if the main thread waits for work that waits for that server. The ARA cases share one
/// initialization of their plugin's factory, which closes only for the last of them.
static TURN: RwLock<()> = RwLock::new(());

/// The trial of a case. Every case is made into one here, so that each takes its turn.
pub(crate) fn trial(name: String, runs: Runs, run: impl FnOnce() + Send + 'static) -> Trial {
    Trial::test(name, move || {
        let _turn = match runs {
            Runs::Beside => (Some(TURN.read()), None),
            Runs::Alone => (None, Some(TURN.write())),
        };
        run();
        Ok(())
    })
}

/// What a case asks the main thread through.
#[derive(Clone)]
pub(crate) struct App(Sender<Job>);

/// What the main thread has.
pub(crate) struct Main {
    pub(crate) marker: MainThreadMarker,
    program: ChildProgram,
    server: Option<Server>,
    /// The servers of the plugins that have their own.
    servers: HashMap<usize, Server>,
    /// Their processes.
    server_processes: HashMap<usize, String>,
    folder: tempfile::TempDir,
    plugins: HashMap<usize, Box<dyn Loaded>>,
    states: HashMap<Format, State>,
    loaded: usize,
    /// What a case keeps on this thread beside a plugin, such as its ARA document. Dropped after the plugins.
    #[cfg(feature = "ara")]
    pub(crate) kept: HashMap<usize, Box<dyn Any>>,
    /// After the plugins, which are dropped first.
    pub(crate) work: Work,
}

/// Runs the cases on threads of their own, and what they ask of the main thread on this one.
pub(crate) fn run(trials: impl FnOnce(&App) -> Vec<Trial>) {
    // In a server too, which is this program again.
    au::register();
    let program = ChildProgram::init().expect("the running program's path");
    let args = Arguments::from_args();
    let (jobs, queue): (_, Receiver<Job>) = channel();
    let trials = trials(&App(jobs));
    let cases = thread::spawn(move || libtest_mimic::run(&args, trials));
    let mut main = Main {
        marker: MainThreadMarker::new().expect("this is the main thread"),
        program,
        server: None,
        servers: HashMap::new(),
        server_processes: HashMap::new(),
        folder: tempfile::tempdir().expect("a folder"),
        plugins: HashMap::new(),
        states: HashMap::new(),
        loaded: 0,
        #[cfg(feature = "ara")]
        kept: HashMap::new(),
        work: Work::new(),
    };
    // Ends when the last case is dropped.
    for job in queue {
        job(&mut main);
    }
    drop(main);
    cases.join().expect("the cases end").exit();
}

/// Which format, and where the plugin runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Hosting {
    pub(crate) format: Format,
    pub(crate) in_server: bool,
}

impl Hosting {
    /// Every format this system has, in this process and in a server.
    pub(crate) fn all() -> impl Iterator<Item = Self> {
        [false, true].into_iter().flat_map(|in_server| {
            let formats = [Format::Clap, Format::Vst3].into_iter().chain(au::FORMAT);
            formats.map(move |format| Self { format, in_server })
        })
    }

    /// The id of the test plugin's parameter `number`. That of an Audio Unit is made from the parameter's name.
    pub(crate) fn param(self, number: u32) -> ParamId {
        const NAMES: [&str; 5] = ["gain", "mode", "meter", "hidden", "script"];
        match NAMES.get(number as usize) {
            Some(name) if self.format == Format::Au => ParamId::from_name(name),
            _ => ParamId::new(number),
        }
    }
}

impl fmt::Display for Hosting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.format {
            Format::Clap => "clap",
            Format::Au => "au",
            _ => "vst3",
        })?;
        f.write_str(if self.in_server {
            "_in_server"
        } else {
            "_in_process"
        })
    }
}

/// A plugin to load, and the node to make for it.
#[derive(Clone)]
pub(crate) struct Case {
    pub(crate) hosting: Hosting,
    /// The test plugin's script word.
    pub(crate) word: u32,
    /// The parameters with a control input, each with the value its cell is given.
    pub(crate) inputs: Vec<(u32, f64)>,
    pub(crate) transport: Publisher<Transport>,
    /// Whether the host records, where the case hands the node such a value.
    pub(crate) recording: Option<Param<bool>>,
    pub(crate) mode: ProcessMode,
    /// How long a block of a server is waited for.
    pub(crate) limit: Duration,
    /// Whether its server runs this plugin alone, for a case that ends it.
    pub(crate) own_server: bool,
    /// The groups of each event input that are the plugin's.
    pub(crate) groups: GroupsSpanned,
    /// The events the plugin sends in a block.
    pub(crate) out_events: u32,
    pub(crate) in_events: u32,
    /// The state to load the plugin with, in place of one with the script.
    pub(crate) state: Option<State>,
    /// The value of the test plugin's `Script` parameter in the state it is loaded with.
    pub(crate) script_value: f64,
}

impl Case {
    /// The config of a node as the case asks for it.
    pub(crate) fn node_config(&self) -> PluginNodeConfig {
        let mut config = PluginNodeConfig::new(&self.transport).with_block_limit(self.limit);
        if let Some(recording) = &self.recording {
            config = config.with_recording(recording);
        }
        for &(id, _) in &self.inputs {
            config = config.with_control_input(self.hosting.param(id));
        }
        config
    }
}

/// A node, and what a case reads of its plugin.
pub(crate) struct Made<F: Float> {
    pub(crate) node: PluginNodeOf<F>,
    pub(crate) plugin: usize,
    pub(crate) losses: PluginLosses,
    /// The audio inputs that are the plugin's.
    pub(crate) audio_inputs: usize,
    pub(crate) control_inputs: Vec<AudioInput>,
    /// The cells of the parameters that have control inputs.
    pub(crate) cells: Vec<Param<Normalized>>,
}

/// The node of either hosting.
pub(crate) struct PluginNodeOf<F: Float>(Box<dyn Node<F> + Send>);

impl<F: Float> Node<F> for PluginNodeOf<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        self.0.prepare(cx)
    }
}

impl App {
    /// Runs `job` on the main thread and waits for it.
    pub(crate) fn on_main<T: Send + 'static>(
        &self,
        job: impl FnOnce(&mut Main) -> T + Send + 'static,
    ) -> T {
        let (answer, answered) = channel();
        let job = move |main: &mut Main| {
            let _ = answer.send(catch_unwind(AssertUnwindSafe(|| job(main))));
        };
        self.0.send(Box::new(job)).expect("the main thread runs");
        match answered.recv().expect("the main thread answers") {
            Ok(answer) => answer,
            Err(panic) => resume_unwind(panic),
        }
    }

    /// Loads a plugin and makes its first node.
    pub(crate) fn make<F: Float>(&self, case: &Case) -> Made<F> {
        self.try_make(case)
            .expect("the plugin takes the control inputs")
    }

    pub(crate) fn try_make<F: Float>(&self, case: &Case) -> Result<Made<F>, NodeError> {
        let plugin = self.load::<F>(case);
        let cells = case.inputs.clone();
        let cells: Vec<_> = cells
            .into_iter()
            .map(|(id, value)| {
                // A case may ask for a parameter the plugin does not have.
                let cell = self.find(plugin, case.hosting.param(id));
                if let Some(cell) = &cell {
                    cell.store(normalized(value));
                }
                cell
            })
            .collect();
        let node = self.node::<F>(plugin, case.node_config())?;
        let control_inputs = node.1;
        let (losses, audio_inputs) = self.on_main(move |main| {
            let plugin = main.plugin(plugin);
            let layout = plugin.activation();
            let inputs = layout.layout().inputs().iter().flatten().count();
            (plugin.losses(), inputs)
        });
        Ok(Made {
            node: node.0,
            plugin,
            losses,
            audio_inputs,
            control_inputs,
            cells: cells.into_iter().flatten().collect(),
        })
    }

    /// Loads the plugin of `case`, and returns its number.
    pub(crate) fn load<F: Float>(&self, case: &Case) -> usize {
        let case = case.clone();
        self.on_main(move |main| main.load::<F>(&case))
    }

    /// Another node of a plugin, with its control inputs.
    pub(crate) fn node<F: Float>(
        &self,
        plugin: usize,
        config: PluginNodeConfig,
    ) -> Result<(PluginNodeOf<F>, Vec<AudioInput>), NodeError> {
        self.on_main(move |main| {
            let (node, inputs) = main.plugin(plugin).node(config)?;
            let node = node.downcast::<PluginNodeOf<F>>().expect("its sample type");
            Ok((*node, inputs))
        })
    }

    pub(crate) fn controls(&self, plugin: usize) -> PluginControls {
        self.on_main(move |main| main.plugin(plugin).controls())
    }

    pub(crate) fn find(&self, plugin: usize, id: ParamId) -> Option<Param<Normalized>> {
        self.controls(plugin).find_by_id(id)
    }

    /// Writes a parameter's cell, as a knob of the app does.
    pub(crate) fn set(&self, plugin: usize, id: ParamId, value: f64) {
        let cell = self.find(plugin, id).expect("a parameter");
        cell.store(normalized(value));
    }

    /// Waits for an event of `plugin` that `is_it` says is the one, and returns it.
    pub(crate) fn wait_for(
        &self,
        plugin: usize,
        is_it: impl Fn(&PluginEvent) -> bool + Send + Copy + 'static,
    ) -> PluginEvent {
        let end = Instant::now() + LIMIT;
        loop {
            let found = self.on_main(move |main| {
                let plugin = main.plugin(plugin);
                std::iter::from_fn(|| plugin.try_next_event()).find(is_it)
            });
            if let Some(event) = found {
                return event;
            }
            assert!(Instant::now() < end, "the event does not come");
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// Hands over a plugin with `config`s that cannot be activated, each time what the failure
    /// before handed back, then with a good one. Returns why each failed.
    pub(crate) fn hand_over_until_it_is_taken(
        &self,
        hosting: Hosting,
        unusable: Vec<HostedConfig>,
        usable: HostedConfig,
    ) -> Vec<ErrorKind> {
        self.on_main(move |main| {
            let source = main.source(hosting.format);
            let host = Host::new("tutti-nodes-plugin", "1");
            let mut failures = Vec::new();
            if hosting.in_server {
                let server = main.new_server();
                let mut loading = server.load(source, &host);
                let (mut plugin, mut reports) = loading.recv_timeout(LIMIT).expect("it loads");
                for config in unusable {
                    let queue = &main.work.queue;
                    let mut reply =
                        HostedPlugin::<f32>::from_plugin(plugin, reports, config, queue);
                    let Err(RecvTimeoutError::Failed(failed)) = reply.recv_timeout(LIMIT) else {
                        panic!("it is refused");
                    };
                    failures.push(failed.error().kind());
                    (plugin, reports) = failed.into_inner().expect("the server is there");
                }
                let queue = &main.work.queue;
                let mut reply = HostedPlugin::<f32>::from_plugin(plugin, reports, usable, queue);
                reply.recv_timeout(LIMIT).expect("it is taken");
            } else {
                let mut loading = in_process::Plugin::load(source, &host, main.marker);
                let mut plugin = au::answer(&mut loading);
                for config in unusable {
                    let reply =
                        HostedPlugin::<f32, InProcess>::from_plugin_in_process(plugin, config);
                    let Err(failed) = reply.recv() else {
                        panic!("it is refused");
                    };
                    failures.push(failed.error().kind());
                    plugin = failed.into_inner().expect("an answer");
                }
                let reply = HostedPlugin::<f32, InProcess>::from_plugin_in_process(plugin, usable);
                reply.recv().expect("it is taken");
            }
            failures
        })
    }

    /// The plugin's state.
    pub(crate) fn save(&self, plugin: usize) -> State {
        self.on_main(move |main| {
            let reply = main.plugin(plugin).save();
            reply.recv().expect("a state")
        })
    }

    pub(crate) fn restore(&self, plugin: usize, state: State) {
        self.on_main(move |main| {
            let reply = main.plugin(plugin).restore(&state);
            reply.recv().expect("it is restored");
        });
    }

    #[cfg(feature = "ara")]
    /// Asks the plugin to be loaded again and to be cloned, and returns why not.
    pub(crate) fn load_again(
        &self,
        plugin: usize,
    ) -> (Result<(), ErrorKind>, Result<(), ErrorKind>) {
        self.on_main(move |main| {
            let server = main.new_server();
            let loaded = main.plugins.get_mut(&plugin).expect("a loaded plugin");
            loaded.load_again(&server, &main.work.queue, main.marker)
        })
    }

    pub(crate) fn activation(&self, plugin: usize) -> Activation {
        self.on_main(move |main| main.plugin(plugin).activation())
    }

    pub(crate) fn is_converted_to_f32(&self, plugin: usize) -> bool {
        self.on_main(move |main| main.plugin(plugin).is_converted_to_f32())
    }

    pub(crate) fn port_configs(&self, plugin: usize) -> Vec<PortConfig> {
        self.on_main(move |main| main.plugin(plugin).port_configs())
    }

    pub(crate) fn select_port_config(&self, plugin: usize, id: PortConfigId) -> Result<(), Error> {
        self.on_main(move |main| main.plugin(plugin).select_port_config(id).recv())
    }

    pub(crate) fn set_layout(&self, plugin: usize, layout: Layout) -> Result<(), Error> {
        self.on_main(move |main| main.plugin(plugin).set_layout(layout).recv())
    }

    /// Loads a second instance to render offline, in a server of its own if it runs in one, and
    /// returns its number.
    pub(crate) fn clone_offline(&self, plugin: usize, hosting: Hosting) -> usize {
        self.on_main(move |main| {
            let id = main.loaded;
            main.loaded += 1;
            let server = hosting.in_server.then(|| main.new_server());
            let original = main.plugins.get(&plugin).expect("a loaded plugin");
            let clone = original.clone_offline(server.as_ref(), &main.work.queue, main.marker);
            main.plugins.insert(id, clone);
            if let Some(server) = server {
                main.servers.insert(id, server);
            }
            id
        })
    }

    /// Loads the plugin again, in a server of its own if it runs in one.
    pub(crate) fn reload(&self, plugin: usize) {
        self.on_main(move |main| {
            let server = main.servers.contains_key(&plugin);
            let server = server.then(|| main.new_server());
            let mut reply = main
                .plugins
                .get_mut(&plugin)
                .expect("a loaded plugin")
                .reload(server.as_ref(), main.marker);
            match &server {
                // The plugin's background work answers it.
                Some(_) => reply.recv_timeout(LIMIT).expect("it reloads"),
                // It is answered on this thread.
                None => au::answer(&mut reply),
            }
            // The old one, if it has not ended, ends with this.
            if let Some(server) = server {
                main.servers.insert(plugin, server);
            }
        });
    }

    /// Restores the plugin's state with the script `word`, and with `ask` as the value of its
    /// `Script` parameter, which makes it tell its host something.
    pub(crate) fn script(&self, plugin: usize, word: u32, ask: f64) {
        let before = self.save(plugin);
        let mut script = saved(&before);
        script.values[4] = ask;
        let state = with_script(&before, word, script.values);
        self.on_main(move |main| {
            let reply = main.plugin(plugin).restore(&state);
            reply.recv().expect("its script");
        });
    }

    /// Loads a plugin whose queue belongs to a graph of its own, then drops that graph.
    pub(crate) fn load_then_drop_queue<F: Float>(&self, case: &Case) -> usize {
        let case = case.clone();
        self.on_main(move |main| {
            let other = Work::new();
            let kept = std::mem::replace(&mut main.work, other);
            let id = main.load::<F>(&case);
            drop(std::mem::replace(&mut main.work, kept));
            id
        })
    }

    pub(crate) fn save_within(&self, plugin: usize, limit: Duration) -> String {
        self.on_main(move |main| {
            let mut reply = main.plugin(plugin).save();
            match reply.recv_timeout(limit) {
                Ok(_) => "a state".to_owned(),
                Err(error) => format!("{error:?}"),
            }
        })
    }

    #[cfg(target_os = "linux")]
    /// Loads a plugin whose queue nobody serves yet, and returns that queue's graph.
    pub(crate) fn load_unserved<F: Float>(
        &self,
        case: &Case,
    ) -> (
        usize,
        WorkQueue,
        tutti_nodes_plugin::tutti_graph::Graph<f32>,
    ) {
        let case = case.clone();
        self.on_main(move |main| {
            let parts = tutti_nodes_plugin::tutti_graph::Graph::<f32>::builder()
                .workers(0)
                .build()
                .expect("a graph");
            let queue = parts.work_queue;
            let other = Work {
                queue: queue.clone(),
                _graph: tutti_nodes_plugin::tutti_graph::Graph::<f32>::builder()
                    .workers(0)
                    .build()
                    .expect("a graph")
                    .graph,
                thread: None,
            };
            let kept = std::mem::replace(&mut main.work, other);
            let id = main.load::<F>(&case);
            // Its drop would close the queue.
            std::mem::forget(std::mem::replace(&mut main.work, kept));
            (id, queue, parts.graph)
        })
    }

    pub(crate) fn value_to_text(&self, plugin: usize, id: ParamId) -> Result<String, Error> {
        self.on_main(move |main| {
            let mut reply = main.plugin(plugin).value_to_text(id, normalized(0.5));
            reply.recv_timeout(LIMIT).map_err(|error| {
                Error::new(
                    tutti_nodes_plugin::tutti_plugin::ErrorKind::TimedOut,
                    format!("{error:?}"),
                )
            })
        })
    }

    /// Saves the plugin and drops it, and returns what it recorded.
    pub(crate) fn finish(&self, plugin: usize) -> Saved {
        let state = self.save(plugin);
        self.drop_plugin(plugin);
        saved(&state)
    }

    #[cfg(target_os = "linux")]
    /// Drops the `HostedPlugin`, whatever nodes it has.
    pub(crate) fn check_writable(&self, plugin: usize) {
        self.on_main(move |main| drop(main.plugin(plugin).check_writable()));
    }

    pub(crate) fn drop_plugin(&self, plugin: usize) {
        self.on_main(move |main| drop(main.plugins.remove(&plugin).expect("a loaded plugin")));
    }

    #[cfg(target_os = "linux")]
    /// Ends the server of a plugin that has its own.
    /// Stops the process of the plugin's own server, as one that hangs, or lets it go on.
    pub(crate) fn signal_server(&self, plugin: usize, signal: &'static str) {
        send_signal(&self.server_process(plugin), signal);
    }

    #[cfg(target_os = "linux")]
    /// The process of the plugin's own server.
    pub(crate) fn server_process(&self, plugin: usize) -> String {
        self.on_main(move |main| main.server_processes[&plugin].clone())
    }

    #[cfg(target_os = "linux")]
    /// Asks for the plugin's state and does not wait for it.
    pub(crate) fn start_save(&self, plugin: usize) {
        self.on_main(move |main| drop(main.plugin(plugin).save()));
    }

    #[cfg(target_os = "linux")]
    /// Makes the calls that answer at once, and a call whose answer nobody waits for.
    pub(crate) fn call_without_waiting(&self, plugin: usize) {
        self.on_main(move |main| {
            let plugin = main.plugin(plugin);
            drop(plugin.value_to_text(ParamId::new(0), normalized(0.5)));
            drop(plugin.port_configs());
            drop(plugin.activation());
        });
    }

    #[cfg(any(target_os = "linux", feature = "ara"))]
    pub(crate) fn losses(&self, plugin: usize) -> PluginLosses {
        self.on_main(move |main| main.plugin(plugin).losses())
    }

    #[cfg(target_os = "linux")]
    /// Asks for a restart, with the layout it has, and does not wait for it.
    pub(crate) fn start_restart(&self, plugin: usize) {
        self.on_main(move |main| {
            let plugin = main.plugin(plugin);
            let layout = plugin.activation().layout().clone();
            drop(plugin.set_layout(layout));
        });
    }

    #[cfg(target_os = "linux")]
    /// Restarts and asks for a text meanwhile; `kill` ends the server with both waiting.
    pub(crate) fn kill_during_a_restart(&self, plugin: usize) -> String {
        self.on_main(move |main| {
            let server = main.servers.get(&plugin).expect("its own server");
            let loaded = main.plugins.get_mut(&plugin).expect("a plugin");
            let layout = loaded.activation().layout().clone();
            let mut restart = loaded.set_layout(layout);
            std::thread::sleep(Duration::from_millis(100));
            let mut text = loaded.value_to_text(ParamId::new(0), normalized(0.5));
            server.kill();
            let restart = restart.recv_timeout(Duration::from_secs(10));
            let text = text.recv_timeout(Duration::from_secs(10));
            format!("restart: {restart:?}; text: {text:?}")
        })
    }

    pub(crate) fn kill_server(&self, plugin: usize) {
        self.on_main(move |main| main.servers.get(&plugin).expect("its own server").kill());
    }
}

#[cfg(target_os = "linux")]
/// Signals a process from the calling thread, whatever the main thread waits for.
pub(crate) fn send_signal(process: &str, signal: &str) {
    let sent = std::process::Command::new("kill")
        .args([signal, process])
        .status();
    assert!(sent.expect("kill runs").success());
}

/// The processes this one has started, where the system says: `/proc` does on Linux.
fn child_processes() -> std::collections::HashSet<String> {
    let Ok(threads) = std::fs::read_dir("/proc/self/task") else {
        return Default::default();
    };
    let children = threads
        .flatten()
        .filter_map(|thread| std::fs::read_to_string(thread.path().join("children")).ok());
    children
        .flat_map(|list| {
            list.split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .collect()
}

pub(crate) fn normalized(value: f64) -> Normalized {
    Normalized::new(value).expect("a value from 0 to 1")
}

/// A loaded plugin of either hosting.
trait Loaded {
    fn node(&self, config: PluginNodeConfig) -> Result<(AnyBox, Vec<AudioInput>), NodeError>;
    fn controls(&self) -> PluginControls;
    fn losses(&self) -> PluginLosses;
    fn activation(&self) -> Activation;
    #[cfg(target_os = "linux")]
    fn check_writable(&self) -> Vec<(ParamId, Result<(), Error>)>;
    fn try_next_event(&mut self) -> Option<PluginEvent>;
    #[cfg(feature = "ara")]
    /// What reloading it and cloning it answer, `server` being for a plugin in one.
    fn load_again(
        &mut self,
        server: &Server,
        queue: &WorkQueue,
        main: MainThreadMarker,
    ) -> (Result<(), ErrorKind>, Result<(), ErrorKind>);
    fn save(&self) -> Reply<State>;
    fn restore(&self, state: &State) -> Reply<NewerWrites>;
    fn port_configs(&self) -> Vec<PortConfig>;
    fn select_port_config(&self, id: PortConfigId) -> Reply<()>;
    fn value_to_text(&self, id: ParamId, value: Normalized) -> Reply<String>;
    fn set_layout(&self, layout: Layout) -> Reply<()>;
    fn is_converted_to_f32(&self) -> bool;
    /// Loads it again: in `server` if it is in one.
    fn reload(&mut self, server: Option<&Server>, main: MainThreadMarker) -> Reply<()>;
    /// A second instance, to render offline, loaded and ready.
    fn clone_offline(
        &self,
        server: Option<&Server>,
        queue: &WorkQueue,
        main: MainThreadMarker,
    ) -> Box<dyn Loaded>;
}

type AnyBox = Box<dyn Any + Send>;

fn boxed<F: Float, N: Node<F> + Send + 'static>(
    node: N,
    control_input: impl Fn(&N, ParamId) -> Option<AudioInput>,
    config: &[ParamId],
) -> (AnyBox, Vec<AudioInput>) {
    let inputs = config.iter().filter_map(|&id| control_input(&node, id));
    let inputs = inputs.collect();
    (Box::new(PluginNodeOf::<F>(Box::new(node))), inputs)
}

struct InProcessPlugin<F: Float>(HostedPlugin<F, InProcess>);

struct InServerPlugin<F: Float>(HostedPlugin<F>, PluginEvents);

macro_rules! loaded {
    () => {
        fn node(&self, config: PluginNodeConfig) -> Result<(AnyBox, Vec<AudioInput>), NodeError> {
            let ids = config.control_inputs.clone();
            let node = self.0.node(config)?;
            Ok(boxed::<F, _>(node, |node, id| node.control_input(id), &ids))
        }

        fn controls(&self) -> PluginControls {
            self.0.controls()
        }

        fn losses(&self) -> PluginLosses {
            self.0.losses()
        }

        #[cfg(target_os = "linux")]
        fn check_writable(&self) -> Vec<(ParamId, Result<(), Error>)> {
            self.0.check_writable()
        }

        fn activation(&self) -> Activation {
            self.0.activation()
        }

        fn save(&self) -> Reply<State> {
            self.0.save()
        }

        fn restore(&self, state: &State) -> Reply<NewerWrites> {
            self.0.restore(state)
        }

        fn port_configs(&self) -> Vec<PortConfig> {
            self.0.port_configs()
        }

        fn select_port_config(&self, id: PortConfigId) -> Reply<()> {
            self.0.select_port_config(id)
        }

        fn value_to_text(&self, id: ParamId, value: Normalized) -> Reply<String> {
            self.0.value_to_text(id, value)
        }

        fn set_layout(&self, layout: Layout) -> Reply<()> {
            self.0.set_layout(layout)
        }

        fn is_converted_to_f32(&self) -> bool {
            self.0.is_converted_to_f32()
        }
    };
}

impl<F: Float> Loaded for InProcessPlugin<F> {
    loaded!();

    fn reload(&mut self, _: Option<&Server>, main: MainThreadMarker) -> Reply<()> {
        self.0.reload(main)
    }

    fn clone_offline(
        &self,
        _: Option<&Server>,
        _: &WorkQueue,
        main: MainThreadMarker,
    ) -> Box<dyn Loaded> {
        let mut reply = self.0.try_clone_offline(main);
        Box::new(Self(au::answer(&mut reply)))
    }

    fn try_next_event(&mut self) -> Option<PluginEvent> {
        self.0.try_next_event()
    }

    #[cfg(feature = "ara")]
    fn load_again(
        &mut self,
        _: &Server,
        _: &WorkQueue,
        main: MainThreadMarker,
    ) -> (Result<(), ErrorKind>, Result<(), ErrorKind>) {
        let mut reload = self.0.reload(main);
        let mut clone = self.0.try_clone_offline(main);
        (kind_of(&mut reload), kind_of(&mut clone))
    }
}

impl<F: Float> Loaded for InServerPlugin<F> {
    loaded!();

    fn reload(&mut self, server: Option<&Server>, _: MainThreadMarker) -> Reply<()> {
        self.0.reload(server.expect("a server"))
    }

    fn clone_offline(
        &self,
        server: Option<&Server>,
        queue: &WorkQueue,
        _: MainThreadMarker,
    ) -> Box<dyn Loaded> {
        let server = server.expect("a server");
        let mut reply = self.0.try_clone_offline(server, queue);
        let (plugin, events) = reply.recv_timeout(LIMIT).expect("it loads");
        Box::new(Self(plugin, events))
    }

    fn try_next_event(&mut self) -> Option<PluginEvent> {
        self.1.try_next()
    }

    #[cfg(feature = "ara")]
    fn load_again(
        &mut self,
        server: &Server,
        queue: &WorkQueue,
        _: MainThreadMarker,
    ) -> (Result<(), ErrorKind>, Result<(), ErrorKind>) {
        let mut reload = self.0.reload(server);
        let mut clone = self.0.try_clone_offline(server, queue);
        (kind_of(&mut reload), kind_of(&mut clone))
    }
}

#[cfg(feature = "ara")]
/// The kind of the error a call was answered with.
fn kind_of<T>(reply: &mut Reply<T>) -> Result<(), ErrorKind> {
    use tutti_nodes_plugin::tutti_plugin::server::RecvTimeoutError;
    match reply.recv_timeout(LIMIT) {
        Ok(_) => Ok(()),
        Err(RecvTimeoutError::Failed(error)) => Err(error.kind()),
        Err(error) => panic!("no answer: {error}"),
    }
}

fn saved(state: &State) -> Saved {
    transcript::parse(&au::transcript(&state.component)).expect("the test plugin's state")
}

fn with_script(before: &State, word: u32, values: [f64; transcript::VALUES]) -> State {
    let mut state = State::default();
    let script = transcript::encode(&Saved {
        word,
        values,
        ..Saved::default()
    });
    state.component = au::state_like(&before.component, script);
    state
}

impl Main {
    #[cfg(feature = "ara")]
    /// The server the cases share.
    pub(crate) fn shared_server(&mut self) -> &Server {
        if self.server.is_none() {
            self.server = Some(self.new_server());
        }
        self.server.as_ref().expect("started above")
    }

    #[cfg(feature = "ara")]
    /// The ARA test plugin of `format`, which is a file of its own.
    pub(crate) fn ara_source(&self, format: Format) -> PluginSource {
        let name = match format {
            Format::Clap => "ara.clap",
            _ => "ara.vst3",
        };
        let file = self.folder.path().join(name);
        if !file.exists() {
            install("tutti_nodes_ara_test_plugin", &file);
        }
        file.into()
    }

    #[cfg(feature = "ara")]
    /// Keeps a plugin of this process that a case loaded itself, and returns its number.
    pub(crate) fn add_in_process<F: Float>(&mut self, plugin: HostedPlugin<F, InProcess>) -> usize {
        self.add(Box::new(InProcessPlugin(plugin)))
    }

    #[cfg(feature = "ara")]
    /// Keeps a plugin of a server that a case loaded itself, and returns its number.
    pub(crate) fn add_in_server<F: Float>(
        &mut self,
        plugin: HostedPlugin<F>,
        events: PluginEvents,
    ) -> usize {
        self.add(Box::new(InServerPlugin(plugin, events)))
    }

    #[cfg(feature = "ara")]
    fn add(&mut self, plugin: Box<dyn Loaded>) -> usize {
        let id = self.loaded;
        self.loaded += 1;
        self.plugins.insert(id, plugin);
        id
    }

    fn new_server(&self) -> Server {
        let timeouts = Timeouts::new().with_spawn(LIMIT);
        let reply = Server::spawn(&self.program, timeouts);
        reply.recv().expect("a server")
    }

    fn plugin(&mut self, plugin: usize) -> &mut dyn Loaded {
        self.plugins
            .get_mut(&plugin)
            .expect("a loaded plugin")
            .as_mut()
    }

    /// What to load the test plugin from: an Audio Unit has no file.
    fn source(&self, format: Format) -> PluginSource {
        let name = match format {
            Format::Clap => "shared.clap",
            Format::Au => return au::source(),
            _ => "shared.vst3",
        };
        let file = self.folder.path().join(name);
        if !file.exists() {
            install("tutti_nodes_test_plugin", &file);
        }
        file.into()
    }

    /// The state of the test plugin of `format` with nothing done to it.
    fn fresh_state(&mut self, format: Format) -> State {
        if let Some(state) = self.states.get(&format) {
            return state.clone();
        }
        let source = self.source(format);
        let host = Host::new("tutti-nodes-plugin", "1");
        let mut plugin = au::answer(in_process::Plugin::load(source, &host, self.marker));
        let state = plugin.save(StatePurpose::Project).expect("a state");
        self.states.insert(format, state.clone());
        state
    }

    fn load<F: Float>(&mut self, case: &Case) -> usize {
        let format = case.hosting.format;
        let state = match &case.state {
            Some(state) => state.clone(),
            None => {
                let before = self.fresh_state(format);
                let mut values = saved(&before).values;
                values[4] = case.script_value;
                with_script(&before, case.word, values)
            }
        };
        let source = self.source(format);
        let host = Host::new("tutti-nodes-plugin", "1");
        let render = tutti_graph_node::RenderConfig::default();
        let capacity = Capacity {
            out_events: NonZeroU32::new(case.out_events).expect("one or more"),
            events: NonZeroU32::new(case.in_events).expect("one or more"),
            ..Capacity::default()
        };
        let mut config = HostedConfig::new(&render)
            .with_capacity(capacity)
            .with_groups(case.groups)
            .with_state(state);
        config.mode = case.mode;
        let id = self.loaded;
        self.loaded += 1;
        let plugin: Box<dyn Loaded> = if case.hosting.in_server {
            let program = &self.program;
            let spawn = || {
                let timeouts = Timeouts::new().with_spawn(LIMIT);
                Server::spawn(program, timeouts).recv().expect("a server")
            };
            let server = if case.own_server {
                let before = child_processes();
                let server = self.servers.entry(id).or_insert_with(spawn);
                if let Some(process) = child_processes().difference(&before).next() {
                    self.server_processes.insert(id, process.clone());
                }
                server
            } else {
                self.server.get_or_insert_with(spawn)
            };
            let mut reply =
                HostedPlugin::<F>::load(server, source, &host, config, &self.work.queue);
            let (plugin, events) = reply.recv_timeout(LIMIT).expect("it loads");
            Box::new(InServerPlugin(plugin, events))
        } else {
            let mut reply =
                HostedPlugin::<F, InProcess>::load_in_process(source, &host, config, self.marker);
            Box::new(InProcessPlugin(au::answer(&mut reply)))
        };
        self.plugins.insert(id, plugin);
        id
    }
}

/// The thread that does the background work of the plugins in servers: the queue of a graph, served.
pub(crate) struct Work {
    pub(crate) queue: WorkQueue,
    /// Its queue closes with it.
    _graph: tutti_graph::Graph<f32>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Work {
    fn new() -> Self {
        let parts = tutti_graph::Graph::<f32>::builder()
            .workers(0)
            .build()
            .expect("a graph");
        let queue = parts.work_queue;
        let served = queue.clone();
        let thread = thread::spawn(move || served.run(|failure| panic!("{}", failure.error())));
        Self {
            queue,
            _graph: parts.graph,
            thread: Some(thread),
        }
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        self.queue.close();
        if let Some(thread) = self.thread.take() {
            thread.join().expect("the work ends");
        }
    }
}

/// Copies the test plugin library `package` to `file`: a bundle on macOS.
fn install(package: &str, file: &Path) {
    let module = if cfg!(target_os = "macos") {
        let contents = file.join("Contents");
        fs::create_dir_all(&contents).expect("a folder");
        fs::write(
            contents.join("Info.plist"),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n\
             <key>CFBundleExecutable</key><string>shared</string>\n\
             <key>CFBundleIdentifier</key><string>invalid.tutti.test</string>\n\
             <key>CFBundlePackageType</key><string>BNDL</string>\n</dict></plist>\n",
        )
        .expect("the plist");
        contents.join("MacOS").join("shared")
    } else {
        file.to_owned()
    };
    fs::create_dir_all(module.parent().expect("a folder")).expect("a folder");
    fs::copy(library(package), module).expect("a copy of the plugin");
}

/// The library `package`, in the profile directory above this program.
fn library(package: &str) -> PathBuf {
    let name = format!(
        "{}{package}{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    let exe = std::env::current_exe().expect("the running program's path");
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join(&name))
        .find(|path| path.is_file())
        .unwrap_or_else(|| {
            let package = package.replace('_', "-");
            panic!("{name} was not found: `cargo build -p {package}` first")
        })
}
