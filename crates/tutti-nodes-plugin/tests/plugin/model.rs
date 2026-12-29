//! Random runs against the rule of who wrote a value last: **the newest writer of a value wins,
//! the app or the plugin**.
//!
//! The model is what the plugin is to have of two values: `Gain`, and whether it is bypassed. An
//! app write, a restore, and a change of the plugin's own (a preset, or a track it is told) each
//! set them, in the order the plugin gets them. After each step, what is heard, what the cells
//! say and what a save loaded elsewhere gives must agree with it.
//!
//! In a server, restores are left in the unserved queue, several at a time, with writes and blocks
//! between them. Restores fail on ports the plugin has not, and reloads on a file that is gone.
//! While a reload is under way, at the gate of the test plugin's activation, values are written,
//! a block runs, and in a server a restore is asked for.
//!
//! No edit in the plugin's window is made while it loads a state: the test plugin changes its
//! values only when it is asked for something.
//!
//! `PLUGIN_MODEL_SEEDS` runs more seeds, and `PLUGIN_MODEL_SEED` one of them.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tutti_nodes_plugin::SavedPlugin;
use tutti_nodes_plugin::tutti_graph::WorkQueue;
use tutti_nodes_plugin::tutti_plugin::{Format, PortConfigId};

use crate::app::{self, App, Case, Hosting, PluginNodeOf, normalized};
use crate::au;
use crate::cases::{EXTRA_FLAGS, GAIN, MODE, Player, VALUES_AT_TRACK, case, word};

const BLOCK: usize = 64;
const SEEDS: u64 = 3;
const STEPS: usize = 40;

/// What the plugin is to have.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Values {
    gain: f64,
    is_bypassed: bool,
    /// Whether its script refuses every block.
    is_refusing: bool,
}

impl Values {
    /// The test plugin says it is bypassed, and plays on.
    fn heard(self) -> f64 {
        self.gain * 12.0 - 12.0
    }
}

struct Random(u64);

impl Random {
    fn below(&mut self, count: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % count
    }

    fn is_one_in(&mut self, count: u64) -> bool {
        self.below(count) == 0
    }

    fn gain(&mut self) -> f64 {
        self.below(8) as f64 / 8.0
    }
}

/// Runs `call` while a thread serves `queue`.
pub(crate) fn served<T>(queue: &WorkQueue, call: impl FnOnce() -> T) -> T {
    struct Stop<'a>(&'a AtomicBool);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }
    let is_done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !is_done.load(Ordering::Acquire) {
                queue.run_for(Duration::from_millis(1), |failure| {
                    panic!("{}", failure.error())
                });
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        let _stop = Stop(&is_done);
        call()
    })
}

struct Run<'a> {
    app: &'a App,
    hosting: Hosting,
    /// Whether it has a bypass parameter; else it changes `Gain` when told its track.
    is_bypassable: bool,
    case: Case,
    plugin: usize,
    /// The plugin's own file, to take away and to gate. An Audio Unit has none.
    file: Option<PathBuf>,
    queue: WorkQueue,
    player: Option<(Player<f32>, PluginNodeOf<f32>)>,
    now: Values,
    /// Whether the plugin changed a value and the app has not let the change be heard of.
    is_unnoticed: bool,
    /// Each save, what a load of it is to give, and whether the app knew every value when it was
    /// made: else what a save says of its parameters is no use without its state.
    saves: Vec<(SavedPlugin, Values, bool)>,
    log: String,
}

impl Run<'_> {
    fn note(&mut self, step: std::fmt::Arguments<'_>) {
        let _ = writeln!(self.log, "  {step}");
    }

    fn write_gain(&mut self, gain: f64) {
        self.note(format_args!("write gain {gain}"));
        self.app.set(self.plugin, self.hosting.param(GAIN), gain);
        self.now.gain = gain;
    }

    fn bypass(&mut self, is_bypassed: bool, random: &mut Random) {
        if !self.is_bypassable {
            return;
        }
        if random.is_one_in(2) {
            self.note(format_args!("set_bypass {is_bypassed}"));
            self.app.set_bypass(self.plugin, is_bypassed);
        } else {
            self.note(format_args!("write the bypass parameter {is_bypassed}"));
            let value = f64::from(u8::from(is_bypassed));
            self.app.set(self.plugin, self.hosting.param(MODE), value);
        }
        self.now.is_bypassed = is_bypassed;
    }

    /// A change of the plugin's own, asked for by the app.
    fn change_by_plugin(&mut self, random: &mut Random) {
        // The test plugin changes the window's half of a VST 3 plugin alone, which is not heard.
        if self.hosting.format != Format::Clap {
            return;
        }
        let gain = if random.is_one_in(2) {
            self.note(format_args!("load a preset"));
            let mut reply = self.app.load_preset(self.plugin);
            reply.wait_timeout(app::LIMIT).expect("it is loaded");
            0.625
        } else if !self.is_bypassable {
            self.note(format_args!("tell the track"));
            self.app.set_track(self.plugin);
            // A fault of `tutti-plugin-host` at ef6f779: a CLAP plugin in this process that says
            // during `set_track` that its values changed is heard at the next take of the
            // notices, which then drops the values set in between. `load_preset` takes them at
            // once and has not this. Excluded: the notices are taken here.
            if !self.hosting.in_server {
                self.app.events(self.plugin);
            }
            0.25
        } else {
            return;
        };
        self.now.gain = gain;
        self.is_unnoticed = true;
        // A preset replaces also what was set and has not reached the plugin, as
        // `Controller::load_preset` says: whether a bypass set just before still holds depends
        // on whether a block ran since. It is set again, so that the run has one answer.
        if self.is_bypassable {
            let is_bypassed = self.now.is_bypassed;
            self.bypass(is_bypassed, random);
        }
    }

    /// Serves the queue, or takes the events, until nothing more comes of what was done.
    fn settle(&mut self) {
        self.note(format_args!("settle"));
        for _ in 0..4 {
            if self.hosting.in_server {
                served(&self.queue, || std::thread::sleep(Duration::from_millis(8)));
            }
            self.app.events(self.plugin);
        }
        self.is_unnoticed = false;
    }

    fn make_or_remove_node(&mut self) {
        if self.player.take().is_some() {
            self.note(format_args!("remove the node"));
            return;
        }
        self.note(format_args!("make a node"));
        let (mut node, _) = self
            .app
            .node::<f32>(self.plugin, self.case.node_config())
            .expect("a node");
        let player = Player::new(&mut node);
        self.player = Some((player, node));
    }

    fn play(&mut self) {
        if self.player.is_none() {
            return;
        }
        self.note(format_args!("play"));
        let now = self.now;
        let Some((player, _)) = self.player.as_mut() else {
            return;
        };
        player.play(&[]);
        let heard = player.play(&[]);
        // A server has its blocks' reports by then.
        let expected = if now.is_refusing { 0.0 } else { now.heard() };
        self.expect(heard == [expected; BLOCK], || {
            format!("heard {}, not {expected}", heard[0])
        });
    }

    fn save(&mut self, random: &mut Random) {
        self.note(format_args!("save"));
        let saved = served(&self.queue, || self.app.save(self.plugin));
        if std::env::var_os("PLUGIN_MODEL_LOG").is_some() {
            let state = saved.state.as_ref().expect("a state");
            let script = app::transcript_of(state);
            let gain = saved
                .parameters
                .iter()
                .find(|p| p.id == self.hosting.param(GAIN));
            self.note(format_args!(
                "  state {:?}, word {:#x}, pending {:?}, {gain:?}",
                script.values[0], script.word, state.pending
            ));
        }
        if self.is_bypassable {
            let is_bypassed = self.now.is_bypassed;
            self.expect(saved.is_bypassed == Some(is_bypassed), || {
                format!("saved as bypassed: {:?}", saved.is_bypassed)
            });
        }
        if random.is_one_in(3) {
            self.open_elsewhere(&saved, self.now);
        }
        self.saves.push((saved, self.now, !self.is_unnoticed));
    }

    fn open_elsewhere(&mut self, saved: &SavedPlugin, values: Values) {
        self.note(format_args!("load the save elsewhere"));
        let opened = self
            .app
            .open(saved.clone(), self.hosting)
            .expect("it loads");
        let gain = self.app.find(opened, self.hosting.param(GAIN));
        let gain = gain.expect("a gain").load();
        self.expect(gain == normalized(values.gain), || {
            format!(
                "the save gives gain {gain:?}, not {}: {saved:?}",
                values.gain
            )
        });
        if self.is_bypassable {
            let is_bypassed = self.app.is_bypassed(opened);
            self.expect(is_bypassed == values.is_bypassed, || {
                format!("the save gives bypassed {is_bypassed}: {saved:?}")
            });
        }
        if !values.is_refusing {
            let (mut node, _) = self
                .app
                .node::<f32>(opened, self.case.node_config())
                .expect("a node");
            let heard = Player::new(&mut node).play(&[]);
            self.expect(heard == [values.heard(); BLOCK], || {
                format!("the save sounds {}, not {}", heard[0], values.heard())
            });
        }
        self.app.drop_plugin(opened);
    }

    /// A save to restore: one of those made, as it is or with a state that is not of its moment,
    /// maybe with a script that refuses blocks.
    fn pick_save(&mut self, random: &mut Random) -> Option<(SavedPlugin, Values)> {
        let count = self.saves.len() as u64;
        if count == 0 {
            return None;
        }
        let at = random.below(count) as usize;
        let (mut saved, mut values, is_known) = self.saves[at].clone();
        if random.is_one_in(3) && is_known {
            let other = self.saves[random.below(count) as usize].clone();
            self.note(format_args!("an old state under save {at}"));
            saved.state = other.0.state.clone();
            saved.has_current_state = false;
            values.is_refusing = other.1.is_refusing;
        }
        if random.is_one_in(5) {
            values.is_refusing = !values.is_refusing;
            let state = saved.state.expect("a state");
            let mut script = app::transcript_of(&state);
            script.word = if values.is_refusing {
                word::LEVEL | word::REFUSE_PROCESS
            } else {
                word::LEVEL
            };
            let mut changed = app::with_script(&state, script.word, script.values);
            changed.pending = state.pending;
            saved.state = Some(changed);
        }
        Some((saved, values))
    }

    /// Restores, in a server maybe several before the first is made, and some of them of ports
    /// the plugin has not.
    fn restore(&mut self, random: &mut Random) {
        if self.saves.is_empty() {
            return;
        }
        let count = match self.hosting.in_server && random.is_one_in(2) {
            true => 2 + random.below(2),
            false => 1,
        };
        let mut replies = Vec::new();
        // What the restores that are not yet made leave: what is written between two calls is
        // replaced by the earlier one.
        let mut left = None;
        for _ in 0..count {
            let Some((mut saved, values)) = self.pick_save(random) else {
                return;
            };
            if let Some(left) = left {
                self.now = left;
            }
            // A restore that fails writes every cell, which would undo a change of the plugin's
            // that the app has not let be heard of.
            let is_to_fail = !self.is_unnoticed && random.is_one_in(4);
            if is_to_fail {
                self.note(format_args!("restore of ports that are not there"));
                let settings = saved.settings.clone();
                saved.settings = settings.with_port_config(PortConfigId::new(987_654));
            } else {
                self.note(format_args!("restore to {values:?}"));
                left = Some(values);
                self.now = values;
                self.is_unnoticed = false;
            }
            replies.push((self.app.start_restore(self.plugin, saved), is_to_fail));
            // In a server nothing of it is done until the queue is served.
            if self.hosting.in_server {
                if random.is_one_in(4) {
                    let gain = random.gain();
                    self.write_gain(gain);
                }
                if random.is_one_in(4) {
                    let is_bypassed = random.is_one_in(2);
                    self.bypass(is_bypassed, random);
                }
                if random.is_one_in(4) {
                    self.play_unchecked();
                }
            }
        }
        for (mut reply, is_to_fail) in replies {
            let restored = served(&self.queue, || reply.wait_timeout(app::LIMIT));
            self.expect(restored.is_err() == is_to_fail, || {
                format!("restored: {restored:?}")
            });
        }
    }

    fn play_unchecked(&mut self) {
        if let Some((player, _)) = self.player.as_mut() {
            player.play(&[]);
            self.note(format_args!("play before it is served"));
        }
    }

    fn restart(&mut self) {
        self.note(format_args!("restart"));
        let layout = self.app.activation(self.plugin).layout().clone();
        served(&self.queue, || self.app.set_layout(self.plugin, layout)).expect("it restarts");
    }

    fn reload(&mut self, random: &mut Random) {
        match self.file.clone() {
            Some(file) if random.is_one_in(4) => self.fail_to_reload(&file),
            Some(file) if random.is_one_in(2) => self.reload_and_more(&file, random),
            _ => {
                self.note(format_args!("reload"));
                served(&self.queue, || self.app.reload(self.plugin));
            }
        }
    }

    fn fail_to_reload(&mut self, file: &Path) {
        self.note(format_args!("reload with the file gone"));
        let away = file.with_extension("away");
        std::fs::rename(file, &away).expect("it is taken away");
        let reloaded = served(&self.queue, || self.app.try_reload(self.plugin));
        std::fs::rename(&away, file).expect("it is put back");
        self.expect(reloaded.is_err(), || "it loads a file that is gone".into());
    }

    /// A reload with writes, a block and, in a server, a restore while the new instance is being
    /// activated. In this process, where the main thread makes the reload, the restore is asked
    /// for with it.
    fn reload_and_more(&mut self, file: &Path, random: &mut Random) {
        let picked = random
            .is_one_in(3)
            .then(|| self.pick_save(random))
            .flatten();
        if !self.hosting.in_server
            && let Some((saved, values)) = picked
        {
            self.note(format_args!("reload, and restore to {values:?}"));
            let (mut reloading, restoring) = self.app.start_reload(self.plugin, Some(saved));
            let mut restoring = restoring.expect("asked for");
            self.app.on_main(move |_| {
                au::answer(&mut restoring);
                au::answer(&mut reloading);
            });
            self.now = values;
            self.is_unnoticed = false;
            return;
        }
        self.note(format_args!("reload, waiting at the activation"));
        let beside = |suffix: &str| {
            let mut path = file.as_os_str().to_owned();
            path.push(suffix);
            PathBuf::from(path)
        };
        let (gate, waiting) = (beside(".activate-gate"), beside(".activate-waiting"));
        let _ = std::fs::remove_file(&waiting);
        std::fs::write(&gate, []).expect("a gate");
        let gain = self.app.find(self.plugin, self.hosting.param(GAIN));
        let gain = gain.expect("a gain");
        let bypass = self.app.find(self.plugin, self.hosting.param(MODE));
        let bypass = bypass.expect("a mode");
        let (app, plugin) = (self.app, self.plugin);
        let queue = self.queue.clone();
        // In a server the main thread only asks, and stays free for the restore.
        let in_server = self.hosting.in_server;
        let asked = in_server.then(|| app.start_reload(plugin, None).0);
        std::thread::scope(|scope| {
            let reloading = scope.spawn(move || match asked {
                Some(mut reply) => {
                    served(&queue, || reply.wait_timeout(app::LIMIT)).expect("it reloads");
                }
                None => app.reload(plugin),
            });
            let end = Instant::now() + app::LIMIT;
            while !waiting.exists() {
                assert!(Instant::now() < end, "it is not activated:\n{}", self.log);
                std::thread::sleep(Duration::from_millis(1));
            }
            // The cells and the node do without the main thread, which the gate may hold.
            let mut restoring = None;
            if let Some((saved, values)) = picked {
                self.note(format_args!("  restore to {values:?}"));
                restoring = Some(app.start_restore(plugin, saved));
                self.now = values;
                self.is_unnoticed = false;
            }
            if random.is_one_in(2) {
                let value = random.gain();
                self.note(format_args!("  write gain {value}"));
                gain.store(normalized(value));
                self.now.gain = value;
            }
            if self.is_bypassable && random.is_one_in(2) {
                let is_bypassed = random.is_one_in(2);
                self.note(format_args!("  write the bypass parameter {is_bypassed}"));
                bypass.store(normalized(f64::from(u8::from(is_bypassed))));
                self.now.is_bypassed = is_bypassed;
            }
            if random.is_one_in(2) {
                self.play_unchecked();
            }
            std::fs::remove_file(&gate).expect("the gate opens");
            reloading.join().expect("it is loaded again");
            if let Some(mut restoring) = restoring {
                served(&self.queue, || restoring.wait_timeout(app::LIMIT)).expect("it is restored");
            }
        });
    }

    fn expect(&self, holds: bool, what: impl FnOnce() -> String) {
        assert!(holds, "{}\nafter:\n{}", what(), self.log);
    }

    fn check_cells(&mut self) {
        if self.is_unnoticed {
            return;
        }
        let gain = self.app.find(self.plugin, self.hosting.param(GAIN));
        let gain = gain.expect("a gain").load();
        self.expect(gain == normalized(self.now.gain), || {
            format!("the gain cell says {gain:?}, not {}", self.now.gain)
        });
        if self.is_bypassable {
            let is_bypassed = self.app.is_bypassed(self.plugin);
            self.expect(is_bypassed == self.now.is_bypassed, || {
                format!("it says bypassed {is_bypassed}")
            });
        }
    }
}

fn run(app: &App, hosting: Hosting, seed: u64) {
    let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let is_bypassable = random.is_one_in(2);
    let mut case = case(hosting, word::LEVEL);
    case.script_value = if is_bypassable {
        EXTRA_FLAGS
    } else {
        VALUES_AT_TRACK
    };
    case.own_server = hosting.in_server;
    let folder = tempfile::tempdir().expect("a folder");
    let file =
        (hosting.format != Format::Au).then(|| app.install_apart(hosting.format, folder.path()));
    case.file = file.clone();
    let (plugin, queue, graph) = app.load_unserved::<f32>(&case);
    let gain = app.find(plugin, hosting.param(GAIN)).expect("a gain");
    let mut run = Run {
        app,
        hosting,
        is_bypassable,
        case,
        plugin,
        file,
        queue,
        player: None,
        now: Values {
            gain: gain.load().get(),
            is_bypassed: false,
            is_refusing: false,
        },
        is_unnoticed: false,
        saves: Vec::new(),
        log: format!("  seed {seed} of {hosting}, bypassable {is_bypassable}\n"),
    };
    for _ in 0..STEPS {
        match random.below(20) {
            0..=2 => {
                let gain = random.gain();
                run.write_gain(gain);
            }
            3 => {
                let is_bypassed = random.is_one_in(2);
                run.bypass(is_bypassed, &mut random);
            }
            4..=5 => run.change_by_plugin(&mut random),
            6..=8 => run.play(),
            9..=10 => run.save(&mut random),
            11..=12 => run.restore(&mut random),
            13 => run.restart(),
            14 => run.reload(&mut random),
            15..=16 => run.make_or_remove_node(),
            _ => run.settle(),
        }
        run.check_cells();
    }
    run.settle();
    run.check_cells();
    if run.player.is_none() {
        run.make_or_remove_node();
    }
    run.play();
    let saved = served(&run.queue, || app.save(plugin));
    run.open_elsewhere(&saved, run.now);
    run.player = None;
    app.drop_plugin(plugin);
    run.queue.close();
    drop(graph);
}

pub(crate) fn the_newest_writer_of_a_value_wins(app: &App, hosting: Hosting) {
    let number = |name: &str| std::env::var(name).ok()?.parse::<u64>().ok();
    if let Some(seed) = number("PLUGIN_MODEL_SEED") {
        return run(app, hosting, seed);
    }
    for seed in 0..number("PLUGIN_MODEL_SEEDS").unwrap_or(SEEDS) {
        run(app, hosting, seed);
    }
}
