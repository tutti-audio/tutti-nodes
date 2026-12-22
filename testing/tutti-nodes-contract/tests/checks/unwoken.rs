//! The node crates whose processors a write does not wake yet. A processor is finished with
//! `Ports::finish_unwoken` while its crate is on the list and with `Ports::finish` once it is off,
//! and the list only shrinks: a crate added here is a node that stopped waking.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

/// The node crates with a processor that is not woken.
const TODO: &[&str] = &[
    "tutti-nodes-delay",
    "tutti-nodes-distortion",
    "tutti-nodes-dynamics",
    "tutti-nodes-filter",
    "tutti-nodes-gain",
    "tutti-nodes-modulator",
    "tutti-nodes-oscillator",
    "tutti-nodes-reverb",
    "tutti-nodes-spatial",
];

/// Whether any source file under `dir` finishes a processor unwoken.
fn finishes_unwoken(dir: &Path) -> bool {
    let entries = fs::read_dir(dir).expect("a source directory");
    entries.into_iter().any(|entry| {
        let path = entry.expect("an entry").path();
        if path.is_dir() {
            finishes_unwoken(&path)
        } else {
            let text = fs::read_to_string(&path).expect("a source file");
            text.contains(".finish_unwoken(")
        }
    })
}

#[test]
fn the_crates_that_finish_a_processor_unwoken_are_the_listed_ones() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates");
    let found: BTreeSet<String> = fs::read_dir(&crates)
        .expect("the crates of the workspace")
        .map(|entry| entry.expect("an entry"))
        // The crate that declares the method names it in its docs alone.
        .filter(|entry| entry.file_name() != "tutti-nodes-control")
        .filter(|entry| finishes_unwoken(&entry.path().join("src")))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    let listed: BTreeSet<String> = TODO.iter().map(|&name| name.to_owned()).collect();
    assert_eq!(found, listed, "take a crate off the list once it has none");
}
