//! `check-revisions`: `Cargo.lock` takes one revision of each tutti-audio repository.
//!
//! Two revisions of one repository are two sets of crates whose types do not unify,
//! and one can come in through an upstream's own manifest, so the lockfile is read
//! and not this repository's manifest. A repository is one `source` in the whole
//! lock, the requested revision and the commit alike, and a tutti-audio package is
//! in it once, whatever it comes from.

use std::collections::{BTreeMap, BTreeSet};

use crate::Report;
use crate::toml::{self, Value};
use crate::tree::Tree;

/// The git sources of the repositories the rule is about, as a lockfile writes them.
const ORGANIZATION: &str = "git+https://github.com/tutti-audio/";

pub(crate) fn check(tree: &dyn Tree) -> Report {
    let mut report = Report::default();
    let entries = match tree.read("Cargo.lock").map(|text| toml::parse(&text)) {
        Some(Ok(entries)) => entries,
        Some(Err(fault)) => {
            report.findings.push(format!("Cargo.lock: {fault}"));
            return report;
        }
        None => {
            report.findings.push("Cargo.lock cannot be read".to_owned());
            return report;
        }
    };

    // Each package's name and source, by its place in the file.
    let mut packages: BTreeMap<&str, (&str, &str)> = BTreeMap::new();
    for entry in &entries {
        let ([table, index, key], Value::Text(text)) = (&entry.path[..], &entry.value) else {
            continue;
        };
        if table != "package" {
            continue;
        }
        let package = packages.entry(index).or_default();
        match key.as_str() {
            "name" => package.0 = text,
            "source" => package.1 = text,
            _ => {}
        }
    }

    // The sources of each repository, and the sources of each name.
    let mut repositories: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    let mut names: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for &(name, source) in packages.values() {
        names.entry(name).or_default().push(source);
        if let Some(rest) = source.strip_prefix(ORGANIZATION) {
            let repository = rest.split(['?', '#']).next().unwrap_or(rest);
            let repository = repository.trim_end_matches(".git").to_ascii_lowercase();
            repositories.entry(repository).or_default().insert(source);
        }
    }
    if repositories.is_empty() {
        report
            .findings
            .push("Cargo.lock has no package of a tutti-audio repository".to_owned());
    }
    for (repository, sources) in &repositories {
        if sources.len() > 1 {
            let list: Vec<&str> = sources.iter().copied().collect();
            report.findings.push(format!(
                "{repository} is taken {} ways: {}",
                sources.len(),
                list.join(", ")
            ));
        }
    }
    for (name, sources) in &names {
        let ours = sources.iter().any(|s| s.starts_with(ORGANIZATION));
        if ours && sources.len() > 1 {
            report
                .findings
                .push(format!("{name} is in Cargo.lock {} times", sources.len()));
        }
    }
    report.summary.push(format!(
        "check-revisions: {} tutti-audio repositories",
        repositories.len()
    ));
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::Memory;

    fn package(name: &str, source: &str) -> String {
        format!("[[package]]\nname = \"{name}\"\nversion = \"0.1.0\"\nsource = \"{source}\"\n\n")
    }

    fn git(repository: &str, revision: &str) -> String {
        format!("{ORGANIZATION}{repository}?rev={revision}#{revision}")
    }

    fn findings(packages: &[(&str, String)]) -> Vec<String> {
        let mut lock = "version = 4\n\n".to_owned();
        for (name, source) in packages {
            lock.push_str(&package(name, source));
        }
        check(&Memory([("Cargo.lock".to_owned(), lock)].into())).findings
    }

    const REGISTRY: &str = "registry+https://github.com/rust-lang/crates.io-index";

    #[test]
    fn one_revision_of_each_repository_passes() {
        let found = findings(&[
            ("tutti-units", git("tutti-units", "aaa")),
            ("tutti-tempo", git("tutti-units", "aaa")),
            ("tutti-rt-slot", git("tutti-rt", "bbb")),
            // Two versions of a crate of the registry are not this gate's concern.
            ("syn", REGISTRY.to_owned()),
            ("syn", REGISTRY.to_owned()),
        ]);
        assert_eq!(found, Vec::<String>::new());
    }

    /// The revision an upstream's manifest asks for differs from this repository's, for a
    /// crate this repository does not name.
    #[test]
    fn two_revisions_of_a_repository_fail() {
        let found = findings(&[
            ("tutti-units", git("tutti-units", "aaa")),
            ("tutti-tempo", git("tutti-units", "ccc")),
        ]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].starts_with("tutti-units is taken 2 ways: "),
            "{found:?}"
        );
    }

    #[test]
    fn one_commit_asked_for_two_ways_fails() {
        let long = format!("{ORGANIZATION}tutti-units?rev=aaa000#aaa000");
        let short = format!("{ORGANIZATION}tutti-units.git?rev=aaa#aaa000");
        let found = findings(&[("tutti-units", long), ("tutti-tempo", short)]);
        assert_eq!(found.len(), 1, "{found:?}");
    }

    #[test]
    fn a_crate_from_git_and_from_somewhere_else_fails() {
        for other in [REGISTRY.to_owned(), String::new()] {
            let found = findings(&[
                ("tutti-units", git("tutti-units", "aaa")),
                ("tutti-units", other),
            ]);
            assert_eq!(found, ["tutti-units is in Cargo.lock 2 times"]);
        }
    }

    #[test]
    fn a_lock_with_nothing_to_check_or_none_fails() {
        assert_eq!(
            findings(&[("syn", REGISTRY.to_owned())]),
            ["Cargo.lock has no package of a tutti-audio repository"]
        );
        assert_eq!(
            check(&Memory(Default::default())).findings,
            ["Cargo.lock cannot be read"]
        );
    }
}
