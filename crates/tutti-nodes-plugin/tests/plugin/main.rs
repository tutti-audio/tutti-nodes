//! The plugin node over the test plugin of `tutti-plugin`, in each format and each hosting.
//!
//! A plugin is loaded on the main thread and makes audio on another, so this program has no harness: the main thread
//! runs what the cases ask of it, and the cases run on threads of their own. It is also the server of the cases that
//! need one.
//!
//! The library it loads is built first: `cargo build -p tutti-nodes-test-plugin`.

#[cfg(not(target_family = "wasm"))]
mod app;
#[cfg(target_os = "macos")]
#[path = "au/macos.rs"]
mod au;
#[cfg(all(not(target_os = "macos"), not(target_family = "wasm")))]
#[path = "au/absent.rs"]
mod au;
#[cfg(not(target_family = "wasm"))]
mod cases;
#[cfg(not(target_family = "wasm"))]
mod graph;
#[cfg(not(target_family = "wasm"))]
mod handover;
#[cfg(not(target_family = "wasm"))]
mod lifecycle;
#[cfg(not(target_family = "wasm"))]
mod run;
#[cfg(not(target_family = "wasm"))]
mod table;

#[cfg(not(target_family = "wasm"))]
#[global_allocator]
static ALLOCATOR: tutti_graph_contract::Counting = tutti_graph_contract::Counting;

#[cfg(not(target_family = "wasm"))]
fn main() -> std::process::ExitCode {
    // In both processes: a server has to know the unit it is to load.
    au::register();
    if tutti_plugin_server::started_as_server() {
        return tutti_plugin_server::run().into();
    }
    app::run(|app| {
        let mut trials = table::trials(app);
        trials.extend(cases::trials(app));
        trials
    });
    std::process::ExitCode::SUCCESS
}

#[cfg(target_family = "wasm")]
fn main() {}
