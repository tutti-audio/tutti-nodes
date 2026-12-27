//! The app of the cases: the main thread, and the plugins it loaded.

use arc_lend::Publisher;
use std::collections::HashMap;
use std::fmt;
use std::num::NonZeroU32;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;
use std::{fs, thread};

use libtest_mimic::{Arguments, Trial};
use tutti_buffers::Float;
use tutti_graph_node::{AudioInput, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_plugin::tutti_plugin::param::ParamId;
use tutti_nodes_plugin::tutti_plugin::server::Server;
use tutti_nodes_plugin::tutti_plugin::{
    Capacity, ChildProgram, Format, Host, Layout, MainThreadMarker, Notice, PluginSource,
    ProcessMode, Setup, State, StatePurpose, in_process, server,
};
use tutti_nodes_plugin::tutti_timeline::Transport;
use tutti_nodes_plugin::{AddControlError, PluginControls, PluginNode, PluginReadings};
use tutti_param::Param;
use tutti_shared_plugin::transcript::{self, Saved};
use tutti_ump::function_block::GroupsSpanned;
use tutti_units::Normalized;

use crate::au;

/// Only a hang runs this out.
pub(crate) const LIMIT: Duration = Duration::from_secs(60);

type Job = Box<dyn FnOnce(&mut Main) + Send>;

/// What a case asks the main thread through.
#[derive(Clone)]
pub(crate) struct App(Sender<Job>);

/// What the main thread has.
pub(crate) struct Main {
    marker: MainThreadMarker,
    program: ChildProgram,
    server: Option<Server>,
    /// The servers of the plugins that have their own.
    servers: HashMap<usize, Server>,
    folder: tempfile::TempDir,
    plugins: HashMap<usize, Box<dyn Loaded>>,
    loaded: usize,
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
        folder: tempfile::tempdir().expect("a folder"),
        plugins: HashMap::new(),
        loaded: 0,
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
    pub(crate) controls: Vec<(u32, Param<Normalized>)>,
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
}

/// A node, and what a case reads of it.
pub(crate) struct Made<F: Float> {
    pub(crate) node: AnyNode<F>,
    pub(crate) plugin: usize,
    pub(crate) readings: PluginReadings,
    /// The audio inputs that are the plugin's.
    pub(crate) inputs: usize,
    pub(crate) controls: Vec<AudioInput>,
}

/// The node of either hosting.
pub(crate) struct AnyNode<F: Float>(Box<dyn Node<F> + Send>);

impl<F: Float> Node<F> for AnyNode<F> {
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

    pub(crate) fn make<F: Float>(&self, case: &Case) -> Made<F> {
        self.try_make(case).expect("the plugin takes the controls")
    }

    pub(crate) fn try_make<F: Float>(&self, case: &Case) -> Result<Made<F>, AddControlError> {
        let case = case.clone();
        self.on_main(move |main| main.make(&case))
    }

    /// Sets a parameter as a knob of the app does.
    pub(crate) fn set(&self, plugin: usize, id: ParamId, value: f64) {
        self.on_main(move |main| main.plugin(plugin).set(id, normalized(value)));
    }

    pub(crate) fn notice(&self, plugin: usize, notice: Notice) {
        self.on_main(move |main| main.plugin(plugin).notice(&notice));
    }

    /// Whether the plugin's processor is back.
    pub(crate) fn has_processor(&self, plugin: usize) -> bool {
        self.on_main(move |main| main.plugin(plugin).take_back())
    }

    /// Deactivates the plugin with the processor the node gave back, and returns what the plugin recorded.
    pub(crate) fn finish(&self, plugin: usize) -> Saved {
        self.on_main(move |main| {
            let plugin = main.plugins.remove(&plugin).expect("a loaded plugin");
            plugin.finish()
        })
    }

    /// Drops the plugin's controller, which ends the plugin while the node still has its processor.
    pub(crate) fn drop_controller(&self, plugin: usize) {
        self.on_main(move |main| drop(main.plugins.remove(&plugin).expect("a loaded plugin")));
    }

    /// Ends the server of a plugin that has its own.
    pub(crate) fn kill_server(&self, plugin: usize) {
        self.on_main(move |main| main.servers.remove(&plugin).expect("its own server").kill());
    }
}

pub(crate) fn normalized(value: f64) -> Normalized {
    Normalized::new(value).expect("a value from 0 to 1")
}

/// A plugin of either hosting, activated and in a node.
trait Loaded {
    fn set(&mut self, id: ParamId, value: Normalized);
    fn notice(&mut self, notice: &Notice);
    /// Takes the processor back, and returns whether it is here.
    fn take_back(&mut self) -> bool;
    fn finish(self: Box<Self>) -> Saved;
}

struct Local<F: Float> {
    controller: in_process::Controller,
    controls: PluginControls<in_process::Processor<F>>,
    processor: Option<in_process::Processor<F>>,
}

struct Remote<F: Float> {
    controller: server::Controller,
    controls: PluginControls<server::Processor<F>>,
    processor: Option<server::Processor<F>>,
}

impl<F: Float> Loaded for Local<F> {
    fn set(&mut self, id: ParamId, value: Normalized) {
        self.controller
            .set(id, value)
            .expect("the plugin takes the value");
    }

    fn notice(&mut self, notice: &Notice) {
        self.controls.notice(notice);
    }

    fn take_back(&mut self) -> bool {
        self.processor = self.processor.take().or_else(|| self.controls.take_back());
        self.processor.is_some()
    }

    fn finish(mut self: Box<Self>) -> Saved {
        assert!(self.take_back(), "the node has the processor");
        let processor = self.processor.take().expect("it is here");
        let mut plugin = self
            .controller
            .deactivate(processor)
            .expect("the plugin is deactivated")
            .plugin;
        saved(&plugin.save(StatePurpose::Project).expect("a state"))
    }
}

impl<F: Float> Loaded for Remote<F> {
    fn set(&mut self, id: ParamId, value: Normalized) {
        self.controller
            .set(id, value)
            .expect("the plugin takes the value");
    }

    fn notice(&mut self, notice: &Notice) {
        self.controls.notice(notice);
    }

    fn take_back(&mut self) -> bool {
        self.processor = self.processor.take().or_else(|| self.controls.take_back());
        self.processor.is_some()
    }

    fn finish(mut self: Box<Self>) -> Saved {
        assert!(self.take_back(), "the node has the processor");
        let processor = self.processor.take().expect("it is here");
        let deactivated = self.controller.deactivate(processor).recv_timeout(LIMIT);
        let mut plugin = deactivated.expect("the plugin is deactivated").plugin;
        saved(
            &plugin
                .save(StatePurpose::Project)
                .recv_timeout(LIMIT)
                .expect("a state"),
        )
    }
}

fn saved(state: &State) -> Saved {
    transcript::parse(&au::transcript(&state.component)).expect("the test plugin's state")
}

/// The test plugin's state with the script `word`, from the state it has.
fn scripted(before: &State, word: u32) -> State {
    let mut state = State::default();
    let script = transcript::encode(&Saved {
        word,
        values: saved(before).values,
        ..Saved::default()
    });
    state.component = au::state_like(&before.component, script);
    state
}

impl Main {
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
            install(&file);
        }
        file.into()
    }

    fn make<F: Float>(&mut self, case: &Case) -> Result<Made<F>, AddControlError> {
        let source = self.source(case.hosting.format);
        let host = Host::new("tutti-nodes-plugin", "1");
        let config = tutti_graph_node::RenderConfig::default();
        let capacity = Capacity {
            out_events: NonZeroU32::new(case.out_events).expect("one or more"),
            ..Capacity::default()
        };
        let setup = |layout| {
            Setup::new(config.sample_rate(), config.max_block(), layout)
                .with_mode(case.mode)
                .with_capacity(capacity)
        };
        let id = self.loaded;
        self.loaded += 1;
        if case.hosting.in_server {
            let program = &self.program;
            let spawn = || Server::spawn(program, LIMIT).expect("a server");
            let server = if case.own_server {
                self.servers.entry(id).or_insert_with(spawn)
            } else {
                self.server.get_or_insert_with(spawn)
            };
            let (mut plugin, _) = server
                .load(source, &host)
                .recv_timeout(LIMIT)
                .expect("it loads");
            let before = plugin
                .save(StatePurpose::Project)
                .recv_timeout(LIMIT)
                .expect("a state");
            let state = scripted(&before, case.word);
            plugin
                .restore(&state, StatePurpose::Project)
                .recv_timeout(LIMIT)
                .expect("its script");
            let ports = plugin.ports().recv_timeout(LIMIT).expect("its ports");
            let setup = setup(Layout::default_for(&ports));
            let inputs = setup.layout.inputs().iter().flatten().count();
            let (controller, processor) = plugin
                .activate::<F>(setup.clone())
                .recv_timeout(LIMIT)
                .expect("it is activated");
            let (node, controls) =
                PluginNode::in_server(processor, &controller, &setup, &case.transport, case.limit);
            let mut node = node.with_groups(case.groups);
            if let Some(recording) = &case.recording {
                node = node.with_recording(recording);
            }
            let added = case
                .controls
                .iter()
                .map(|(id, value)| node.add_control(case.hosting.param(*id), value));
            let added = added.collect::<Result<_, _>>()?;
            let readings = controls.readings.clone();
            self.plugins.insert(
                id,
                Box::new(Remote {
                    controller,
                    controls,
                    processor: None,
                }),
            );
            Ok(Made {
                node: AnyNode(Box::new(node)),
                plugin: id,
                readings,
                inputs,
                controls: added,
            })
        } else {
            let mut plugin = au::answer(in_process::Plugin::load(source, &host, self.marker));
            let before = plugin.save(StatePurpose::Project).expect("a state");
            plugin
                .restore(&scripted(&before, case.word), StatePurpose::Project)
                .expect("its script");
            let setup = setup(Layout::default_for(&plugin.ports().expect("its ports")));
            let inputs = setup.layout.inputs().iter().flatten().count();
            let (controller, processor) = plugin
                .activate::<F>(setup.clone())
                .expect("it is activated");
            let (node, controls) = PluginNode::new(processor, &controller, &setup, &case.transport);
            let mut node = node.with_groups(case.groups);
            if let Some(recording) = &case.recording {
                node = node.with_recording(recording);
            }
            let added = case
                .controls
                .iter()
                .map(|(id, value)| node.add_control(case.hosting.param(*id), value));
            let added = added.collect::<Result<_, _>>()?;
            let readings = controls.readings.clone();
            self.plugins.insert(
                id,
                Box::new(Local {
                    controller,
                    controls,
                    processor: None,
                }),
            );
            Ok(Made {
                node: AnyNode(Box::new(node)),
                plugin: id,
                readings,
                inputs,
                controls: added,
            })
        }
    }
}

/// Copies the test plugin to `file`: a bundle on macOS.
fn install(file: &Path) {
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
    fs::copy(library(), module).expect("a copy of the plugin");
}

/// The test plugin's library, in the profile directory above this program.
fn library() -> PathBuf {
    let name = format!(
        "{}tutti_nodes_test_plugin{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    let exe = std::env::current_exe().expect("the running program's path");
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join(&name))
        .find(|path| path.is_file())
        .unwrap_or_else(|| {
            panic!("{name} was not found: `cargo build -p tutti-nodes-test-plugin` first")
        })
}
