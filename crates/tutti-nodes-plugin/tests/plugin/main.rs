//! The plugin node over the test plugin of `tutti-plugin`, in each format and each hosting.
//!
//! A plugin is loaded on the main thread and makes audio on another, so this program has no harness: the main thread
//! runs what the cases ask of it, and the cases run on threads of their own. It is also the server of the cases that
//! need one.
//!
//! The library it loads is built first: `cargo build -p tutti-nodes-test-plugin`. The ARA cases, with the feature
//! `ara`, load another: `cargo build -p tutti-nodes-ara-test-plugin`.

#[cfg(not(target_family = "wasm"))]
mod app;
#[cfg(all(not(target_family = "wasm"), feature = "ara"))]
mod ara;
#[cfg(all(not(target_family = "wasm"), target_os = "macos"))]
#[path = "au/macos.rs"]
mod au;
#[cfg(all(not(target_family = "wasm"), not(target_os = "macos")))]
#[path = "au/absent.rs"]
mod au;
#[cfg(not(target_family = "wasm"))]
mod cases;
#[cfg(not(target_family = "wasm"))]
mod model;
#[cfg(not(target_family = "wasm"))]
mod replaced;
#[cfg(not(target_family = "wasm"))]
mod table;

#[cfg(not(target_family = "wasm"))]
#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

/// A handle of a plugin of a server may be cloned and go to any thread.
#[cfg(not(target_family = "wasm"))]
const _: fn() = || {
    fn is_handle<T: Clone + Send + Sync>() {}
    is_handle::<tutti_nodes_plugin::HostedPlugin<f32>>();
    is_handle::<tutti_nodes_plugin::HostedPlugin<f64>>();
};

#[cfg(not(target_family = "wasm"))]
fn main() {
    app::run(|app| {
        let mut trials = table::trials(app);
        trials.extend(cases::trials(app));
        trials.extend(replaced::trials(app));
        #[cfg(feature = "ara")]
        trials.extend(ara::trials(app));
        trials
    });
}

#[cfg(target_family = "wasm")]
fn main() {}
