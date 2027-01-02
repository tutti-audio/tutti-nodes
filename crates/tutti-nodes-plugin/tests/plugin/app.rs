//! The app of the cases: the main thread, and the slots it keeps.

use crate::au;
use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::num::NonZeroU32;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use arc_lend::Publisher;
use libtest_mimic::{Arguments, Trial};
use tutti_buffers::{Float, MaxBlock};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor, RenderConfig};
use tutti_nodes_plugin::tutti_timeline::Transport;
use tutti_nodes_plugin::tutti_timeline::tutti_tempo::TempoMap;
use tutti_nodes_plugin::{PluginNode, PluginNodeConfig, PluginNodeControls, PluginNodeError};
use tutti_plugin_client::{Reports, Server, Timeouts};
use tutti_plugin_db::Format;
use tutti_plugin_host as host;
use tutti_plugin_slot::{
    Epoch, Instance, PluginSlot, SavedSlot, SlotEvent, SlotParams, SlotProcessor,
};
use tutti_plugin_types::{Capacity, Host, Layout, ParamId, PluginSource, Setup, State};
use tutti_rt_main_thread::MainThreadMarker;
use tutti_rt_notify::Notifiers;
use tutti_shared_plugin::transcript::{self, Saved};
use tutti_ump::function_block::GroupsSpanned;
use tutti_units::{Bpm, Normalized, SampleRate};

/// Only a hang runs this out.
pub(crate) const LIMIT: Duration = Duration::from_secs(60);

type Job = Box<dyn FnOnce(&mut Main) + Send>;

/// What a case asks the main thread through.
#[derive(Clone)]
pub(crate) struct App(Sender<Job>);

/// What the main thread has.
pub(crate) struct Main {
    marker: MainThreadMarker,
    server: Option<Server>,
    notifiers: Notifiers,
    folder: tempfile::TempDir,
    slots: HashMap<usize, Box<dyn Any>>,
    loaded: usize,
    /// The servers of the slots that have one of their own, each with its process.
    servers: HashMap<usize, (Server, Vec<String>)>,
    /// For each slot, what loads a plugin into it.
    hosts: HashMap<usize, Host>,
}

/// Runs the cases on threads of their own, and what they ask of the main thread on this one.
pub(crate) fn run(trials: impl FnOnce(&App) -> Vec<Trial>) {
    let args = Arguments::from_args();
    let (jobs, queue): (_, Receiver<Job>) = channel();
    let trials = trials(&App(jobs));
    let cases = thread::spawn(move || libtest_mimic::run(&args, trials));
    let (notifiers, tick) = Notifiers::new();
    thread::spawn(move || tick.expect("a tick").run());
    let mut main = Main {
        marker: MainThreadMarker::new().expect("this is the main thread"),
        server: None,
        notifiers,
        folder: tempfile::tempdir().expect("a folder"),
        slots: HashMap::new(),
        loaded: 0,
        servers: HashMap::new(),
        hosts: HashMap::new(),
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
    /// CLAP and VST 3, in this process and in a server.
    pub(crate) fn all() -> impl Iterator<Item = Self> {
        [false, true].into_iter().flat_map(|in_server| {
            [Format::Clap, Format::Vst3]
                .into_iter()
                .map(move |format| Self { format, in_server })
        })
    }
}

impl Hosting {
    /// An Audio Unit in this process and in a server, on a system that has them. Fewer cases run
    /// on these than on [`all`](Self::all).
    pub(crate) fn audio_units() -> impl Iterator<Item = Self> {
        au::FORMAT.into_iter().flat_map(|format| {
            [false, true]
                .into_iter()
                .map(move |in_server| Self { format, in_server })
        })
    }
}

/// A processor that has the plugin while something else runs.
pub(crate) trait Holds: Send {
    /// Runs `run` with a block of this processor begun, so that another finds the slot busy.
    fn with_block(&mut self, run: &mut dyn FnMut());
}

impl<P: Instance, F: Float> Holds for SlotProcessor<P, F> {
    fn with_block(&mut self, run: &mut dyn FnMut()) {
        let block = self.try_begin();
        assert!(block.is_ok(), "the plugin is not free");
        run();
        drop(block);
    }
}

impl fmt::Display for Hosting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let format = match self.format {
            Format::Clap => "clap",
            Format::Au => "au",
            _ => "vst3",
        };
        let place = if self.in_server {
            "in_server"
        } else {
            "in_process"
        };
        write!(f, "{format}_{place}")
    }
}

/// A plugin to load, and the node to make for it.
#[derive(Clone)]
pub(crate) struct Case {
    pub(crate) hosting: Hosting,
    /// The test plugin's script word.
    pub(crate) word: u32,
    /// The parameters with a control input, each with the value its knob is given.
    pub(crate) inputs: Vec<(u32, f64)>,
    pub(crate) transport: Publisher<Transport>,
    /// Whether the host records, where the case hands the node such a value.
    pub(crate) recording: Option<tutti_param::Param<bool>>,
    /// The groups of each event input the node takes.
    pub(crate) groups: GroupsSpanned,
    /// The slot's largest block.
    pub(crate) max_block: usize,
    /// A plugin in a server gets one of its own, which the case may stop or end.
    pub(crate) own_server: bool,
    /// The most events a block of the plugin takes, where not the default.
    pub(crate) block_events: Option<NonZeroU32>,
    /// The slot is set up for a graph that renders offline.
    pub(crate) offline: bool,
}

impl Case {
    pub(crate) fn new(hosting: Hosting, word: u32) -> Self {
        let config = RenderConfig::default();
        Self {
            hosting,
            word,
            inputs: Vec::new(),
            transport: Publisher::new(song()),
            recording: None,
            groups: GroupsSpanned::MIN,
            max_block: config.max_block().get(),
            own_server: false,
            block_events: None,
            offline: false,
        }
    }

    pub(crate) fn node_config(&self) -> PluginNodeConfig {
        let mut config = PluginNodeConfig::new(&self.transport)
            .with_block_limit(LIMIT)
            .with_groups(self.groups);
        if let Some(recording) = &self.recording {
            config = config.with_recording(recording);
        }
        for &(id, _) in &self.inputs {
            config = config.with_control_input(ParamId::new(id));
        }
        config
    }
}

/// A stopped song at 120 BPM, at the graph's rate.
pub(crate) fn song() -> Transport {
    let config = RenderConfig::default();
    Transport::new(
        TempoMap::constant(Bpm::new(120.0).expect("a tempo")),
        Default::default(),
        config.sample_rate(),
        config.max_block().samples(),
    )
}

/// A node of either hosting.
pub(crate) struct PluginNodeOf<F: Float>(Box<dyn Node<F> + Send>);

impl<F: Float> Node<F> for PluginNodeOf<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        self.0.prepare(cx)
    }
}

/// A node, and what a case keeps of it.
pub(crate) struct Made<F: Float> {
    pub(crate) node: PluginNodeOf<F>,
    pub(crate) slot: usize,
    pub(crate) controls: PluginNodeControls,
    /// The plugin's audio inputs, before the control inputs.
    pub(crate) audio_inputs: usize,
}

type InProcess = host::Plugin;
type Served = (tutti_plugin_client::Plugin, Reports);

/// A slot of either hosting, as the main thread does things with it.
macro_rules! on_slot {
    ($main:expr, $id:expr, $F:ty, $slot:ident => $what:expr) => {{
        let any = $main.slots.get_mut(&$id).expect("a slot");
        if let Some($slot) = any.downcast_mut::<PluginSlot<InProcess, $F>>() {
            $what
        } else {
            let $slot = any
                .downcast_mut::<PluginSlot<Served, $F>>()
                .expect("a slot of these samples");
            $what
        }
    }};
}

fn make_node<P: Instance, F: Float>(
    slot: &mut PluginSlot<P, F>,
    config: PluginNodeConfig,
) -> Result<(PluginNodeOf<F>, PluginNodeControls, usize), PluginNodeError> {
    let (node, controls) = PluginNode::new(slot, config)?;
    let layout = slot.activation().expect("loaded").layout();
    let audio_inputs = layout.inputs().iter().flatten().count();
    Ok((PluginNodeOf(Box::new(node)), controls, audio_inputs))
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

    /// Loads a plugin in a new slot and makes its first node.
    pub(crate) fn make<F: Float>(&self, case: &Case) -> Made<F> {
        let slot = self.load::<F>(case);
        self.node::<F>(slot, case.node_config())
            .expect("the plugin takes the control inputs")
    }

    pub(crate) fn node<F: Float>(
        &self,
        slot: usize,
        config: PluginNodeConfig,
    ) -> Result<Made<F>, PluginNodeError> {
        self.on_main(move |main| {
            let (node, controls, audio_inputs) =
                on_slot!(main, slot, F, plugin_slot => make_node(plugin_slot, config))?;
            Ok(Made {
                node,
                slot,
                controls,
                audio_inputs,
            })
        })
    }

    /// Loads the plugin of `case` in a new slot, and returns the slot's number.
    pub(crate) fn load<F: Float>(&self, case: &Case) -> usize {
        let case = case.clone();
        self.on_main(move |main| main.load::<F>(&case))
    }

    /// A slot made from `saved` with no plugin yet: [`install`](Self::install) gives it one.
    pub(crate) fn load_saved<F: Float>(&self, case: &Case, saved: SavedSlot) -> usize {
        let case = case.clone();
        self.on_main(move |main| main.load_saved::<F>(&case, saved))
    }

    /// Loads the plugin of `case` into the slot, and returns what the slot then told the app.
    pub(crate) fn install<F: Float>(&self, case: &Case, slot: usize) -> Vec<String> {
        let case = case.clone();
        self.on_main(move |main| {
            main.install::<F>(&case, slot);
            let mut told = Vec::new();
            on_slot!(main, slot, F, plugin_slot => {
                while let Some(event) = plugin_slot.try_next_event() {
                    told.push(format!("{event:?}"));
                }
            });
            told
        })
    }

    /// Takes the slot's events until `until` says so, for up to [`LIMIT`].
    pub(crate) fn poll<F: Float>(
        &self,
        slot: usize,
        until: impl Fn(Option<&SlotEvent>, &SlotParams) -> bool + Send + Sync + 'static,
    ) {
        let until = Arc::new(until);
        let since = Instant::now();
        loop {
            let until = Arc::clone(&until);
            let done = self.on_main(move |main| {
                on_slot!(main, slot, F, plugin_slot => {
                    let event = plugin_slot.try_next_event();
                    until(event.as_ref(), plugin_slot.params())
                })
            });
            if done {
                return;
            }
            assert!(since.elapsed() < LIMIT, "the slot never told it");
            thread::sleep(Duration::from_millis(1));
        }
    }

    pub(crate) fn save<F: Float>(&self, slot: usize) -> SavedSlot {
        self.on_main(move |main| {
            on_slot!(main, slot, F, plugin_slot => {
                let call = plugin_slot.save();
                plugin_slot.wait(call).expect("saved")
            })
        })
    }

    /// The slot's node epoch.
    pub(crate) fn node_epoch<F: Float>(&self, slot: usize) -> Epoch {
        self.on_main(move |main| on_slot!(main, slot, F, plugin_slot => plugin_slot.node_epoch()))
    }

    /// Ends the slot's own server.
    pub(crate) fn kill_server(&self, slot: usize) {
        self.on_main(move |main| main.servers[&slot].0.kill());
    }

    /// Sends `signal` to the process of the slot's own server.
    pub(crate) fn signal_server(&self, slot: usize, signal: &'static str) {
        let processes = self.on_main(move |main| main.servers[&slot].1.clone());
        assert!(!processes.is_empty(), "the server's process is not known");
        for process in processes {
            let sent = Command::new("kill").args([signal, &process]).status();
            assert!(sent.expect("kill runs").success());
            // A stop takes a moment to reach every thread: one still running would answer.
            while signal == "-STOP" && !is_stopped(&process) {
                thread::sleep(Duration::from_millis(1));
            }
        }
    }

    /// Another processor of the slot, to hold the plugin with.
    pub(crate) fn processor<F: Float>(&self, slot: usize) -> Box<dyn Holds> {
        self.on_main(move |main| {
            on_slot!(main, slot, F, plugin_slot => {
                Box::new(plugin_slot.processor()) as Box<dyn Holds>
            })
        })
    }

    /// Takes the plugin out of the slot.
    pub(crate) fn remove<F: Float>(&self, slot: usize) {
        self.on_main(move |main| {
            on_slot!(main, slot, F, plugin_slot => {
                let call = plugin_slot.remove().expect("asked");
                plugin_slot.wait(call).expect("removed");
            });
        });
    }

    /// Restores `state` into the slot.
    pub(crate) fn restore_state<F: Float>(&self, slot: usize, state: State) {
        self.on_main(move |main| {
            let saved = SavedSlot {
                state: Some(state),
                ..SavedSlot::default()
            };
            on_slot!(main, slot, F, plugin_slot => {
                let call = plugin_slot.restore(&saved).expect("asked");
                let refused = plugin_slot.wait(call).expect("restored");
                assert!(refused.is_empty(), "{refused:?}");
            });
        });
    }

    /// Restores a state with the script word `word` into the slot, and activates the plugin
    /// again, so that its tail is read anew.
    pub(crate) fn restore<F: Float>(&self, format: Format, slot: usize, word: u32) {
        self.on_main(move |main| {
            let mut state = State::default();
            let script = transcript::encode(&Saved {
                word,
                ..Saved::default()
            });
            state.component = au::state_of(format, script);
            let saved = SavedSlot {
                state: Some(state),
                ..SavedSlot::default()
            };
            on_slot!(main, slot, F, plugin_slot => {
                let call = plugin_slot.restore(&saved).expect("asked");
                let refused = plugin_slot.wait(call).expect("restored");
                assert!(refused.is_empty(), "{refused:?}");
                let call = plugin_slot.configure(plugin_slot.setup().clone()).expect("asked");
                plugin_slot.wait(call).expect("configured");
            });
        });
    }

    /// Saves the slot, and returns what the test plugin recorded.
    pub(crate) fn recorded<F: Float>(&self, slot: usize) -> Saved {
        self.on_main(move |main| {
            let saved = on_slot!(main, slot, F, plugin_slot => {
                let call = plugin_slot.save();
                plugin_slot.wait(call).expect("saved")
            });
            let state = saved.state.expect("a state");
            transcript::parse(&au::transcript_in(&state.component))
                .expect("the test plugin's state")
        })
    }
}

impl Main {
    fn source(&self, format: Format) -> PluginSource {
        if format == Format::Au {
            return au::source();
        }
        let name = if format == Format::Clap {
            "shared.clap"
        } else {
            "shared.vst3"
        };
        let file = self.folder.path().join(name);
        if !file.exists() {
            install("tutti_nodes_test_plugin", &file);
        }
        file.into()
    }

    fn load<F: Float>(&mut self, case: &Case) -> usize {
        // The state the test plugin has its script in, which its first activation takes: the
        // latency is a script's.
        let mut state = State::default();
        let script = transcript::encode(&Saved {
            word: case.word,
            ..Saved::default()
        });
        state.component = au::state_of(case.hosting.format, script);
        let saved = SavedSlot {
            state: Some(state),
            ..SavedSlot::default()
        };
        let id = self.load_saved::<F>(case, saved);
        self.install::<F>(case, id);
        let any = &self.slots[&id];
        for &(param, value) in &case.inputs {
            let value = Normalized::new(value).expect("a normalized value");
            let params = any
                .downcast_ref::<PluginSlot<InProcess, F>>()
                .map(PluginSlot::params)
                .or_else(|| {
                    any.downcast_ref::<PluginSlot<Served, F>>()
                        .map(PluginSlot::params)
                })
                .expect("a slot");
            if let Some(knob) = params.param(ParamId::new(param)) {
                knob.store(value);
            }
        }
        id
    }

    fn load_saved<F: Float>(&mut self, case: &Case, saved: SavedSlot) -> usize {
        let source = self.source(case.hosting.format);
        let host = Host::new("tutti-nodes-plugin", "1");
        let max_block = MaxBlock::new(tutti_units::Samples::new(case.max_block)).expect("a block");
        // The plugin's ports say the layout.
        let mut plugin = au::answer(host::Plugin::load(source, &host, self.marker));
        let layout = Layout::default_for(&plugin.ports().expect("ports"));
        drop(plugin);
        let mut capacity = Capacity::default();
        capacity.events = case.block_events.unwrap_or(capacity.events);
        let mut setup = Setup::new(SampleRate::HZ_48000, max_block, layout).with_capacity(capacity);
        if case.offline {
            setup.mode = tutti_plugin_types::ProcessMode::Offline;
        }
        let id = self.loaded;
        self.loaded += 1;
        let (any, host): (Box<dyn Any>, Host) = if case.hosting.in_server {
            let slot = PluginSlot::<Served, F>::from_saved(saved, setup, &self.notifiers);
            (Box::new(slot), host)
        } else {
            let (slot, host) = PluginSlot::<InProcess, F>::in_process_from_saved(
                saved,
                setup,
                &self.notifiers,
                host,
            );
            (Box::new(slot), host)
        };
        self.hosts.insert(id, host);
        self.slots.insert(id, any);
        id
    }

    fn server_for(&mut self, case: &Case, id: usize) -> Server {
        if !case.own_server
            && let Some(server) = &self.server
        {
            return server.clone();
        }
        let before = child_processes();
        let program = std::env::current_exe().expect("the running program's path");
        let server = Server::spawn(program, Timeouts::new().with_spawn(LIMIT))
            .wait()
            .expect("a server");
        if case.own_server {
            let new = child_processes().difference(&before).cloned().collect();
            self.servers.insert(id, (server.clone(), new));
        } else {
            self.server = Some(server.clone());
        }
        server
    }

    fn install<F: Float>(&mut self, case: &Case, id: usize) {
        let source = self.source(case.hosting.format);
        let host = self.hosts[&id].clone();
        if case.hosting.in_server {
            let server = self.server_for(case, id);
            let loaded = server.load(source, &host).wait().expect("loads");
            let any = self.slots.get_mut(&id).expect("a slot");
            let slot = any
                .downcast_mut::<PluginSlot<Served, F>>()
                .expect("in a server");
            let call = slot.install(loaded).expect("asked");
            slot.wait(call).expect("installed");
        } else {
            let plugin = au::answer(host::Plugin::load(source, &host, self.marker));
            let any = self.slots.get_mut(&id).expect("a slot");
            let slot = any
                .downcast_mut::<PluginSlot<InProcess, F>>()
                .expect("in this process");
            let call = slot.install(plugin).expect("asked");
            slot.wait(call).expect("installed");
        }
    }
}

/// The processes this one has started, where the system says: `/proc` does on Linux.
fn child_processes() -> HashSet<String> {
    let Ok(threads) = fs::read_dir("/proc/self/task") else {
        return HashSet::new();
    };
    let children = threads
        .flatten()
        .filter_map(|thread| fs::read_to_string(thread.path().join("children")).ok());
    let mut processes = HashSet::new();
    for list in children {
        processes.extend(list.split_whitespace().map(str::to_owned));
    }
    processes
}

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
        .expect("`cargo build -p tutti-nodes-test-plugin` first")
}

/// Whether every thread of `process` is stopped.
fn is_stopped(process: &str) -> bool {
    let threads = fs::read_dir(format!("/proc/{process}/task")).expect("the server is there");
    threads.flatten().all(|thread| {
        let stat = fs::read_to_string(thread.path().join("stat")).unwrap_or_default();
        // The state is the letter after the name, which is in parentheses.
        let state = stat
            .rsplit_once(") ")
            .map(|(_, rest)| rest.starts_with('T'));
        state.unwrap_or(true)
    })
}
