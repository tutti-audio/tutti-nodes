//! The CLAP and VST 3 shells around the ARA test plugin of `tutti-plugin-formats`, built here because cargo builds no
//! library of a git dependency by its name. The ARA cases of `tutti-nodes-plugin` load it:
//! `cargo build -p tutti-nodes-ara-test-plugin` first.
#![forbid(unsafe_code)]

// Linked in for the entry points it exports, which the library exports in turn: it has no item to name.
#[cfg(not(target_family = "wasm"))]
use tutti_ara_test_shell as _;
