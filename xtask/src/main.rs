//! The repository's development commands: `cargo xtask <command>`.
//!
//! Each gate is a pure function of the files, read through [`tree::Tree`], to a
//! [`Report`], and is tested over trees in memory. It is std only.

mod layers;
mod revisions;
mod toml;
mod tree;

use std::path::PathBuf;
use std::process::ExitCode;

const HELP: &str = "cargo xtask <command>

  check-layers      every dependency between the crates goes down the levels of the README's table
  check-revisions   Cargo.lock takes one revision of each tutti-audio repository,
                    and every rev in a tracked *.md file is that revision";

/// What a gate found: lines that say what it checked, and one line for each fault.
#[derive(Debug, Default)]
struct Report {
    summary: Vec<String>,
    findings: Vec<String>,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = args.iter().map(String::as_str).collect::<Vec<_>>();
    let gate: fn(&dyn tree::Tree) -> Report = match command[..] {
        ["check-layers"] => layers::check,
        ["check-revisions"] => revisions::check,
        ["help"] => {
            println!("{HELP}");
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("{HELP}");
            return ExitCode::FAILURE;
        }
    };
    let report = gate(&tree::Disk::new(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."),
    ));
    for line in &report.summary {
        println!("{line}");
    }
    for finding in &report.findings {
        eprintln!("{finding}");
    }
    if report.findings.is_empty() {
        ExitCode::SUCCESS
    } else {
        eprintln!("{}: {} finding(s)", command[0], report.findings.len());
        ExitCode::FAILURE
    }
}
