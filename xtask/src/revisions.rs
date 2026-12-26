//! `check-revisions`: `Cargo.lock` takes one revision of each tutti-audio repository.
//!
//! Two revisions of one repository are two sets of crates whose types do not unify,
//! and one can come in through an upstream's own manifest, so the lockfile is read
//! and not this repository's manifest. A repository is one `source` in the whole
//! lock, the requested revision and the commit alike, and a tutti-audio package is
//! in it once, whatever it comes from.
//!
//! A `rev` that a tracked `*.md` file gives a dependency on a tutti-audio
//! repository is the revision the lockfile has, or a prefix of it: what a reader
//! copies builds with the types used here. A dependency is read from one line,
//! `{ git = .., rev = .. }`, or from the lines of a table of its own. One on this
//! repository, as its manifest names it, or on one the lockfile has no package
//! of, is skipped and counted.

use std::collections::{BTreeMap, BTreeSet};

use crate::Report;
use crate::toml::{self, Value};
use crate::tree::Tree;

/// The git sources of the repositories the rule is about, as a lockfile writes them.
const ORGANIZATION: &str = "git+https://github.com/tutti-audio/";

/// The address a manifest writes a repository of the organization with.
const ADDRESS: &str = "https://github.com/tutti-audio/";

/// The name a repository is known by, from what follows the organization in its
/// address.
fn named(rest: &str) -> String {
    let name = rest.split(['?', '#']).next().unwrap_or(rest);
    let name = name.trim_end_matches('/').trim_end_matches(".git");
    name.to_ascii_lowercase()
}

/// The name of this repository, as the `repository` of its manifest gives it.
fn own(tree: &dyn Tree) -> Option<String> {
    let entries = toml::parse(&tree.read("Cargo.toml")?).ok()?;
    entries
        .into_iter()
        .find_map(|entry| match (&entry.path[..], entry.value) {
            ([.., table, key], Value::Text(url)) if table == "package" && key == "repository" => {
                url.strip_prefix(ADDRESS).map(named)
            }
            _ => None,
        })
}

/// The string that `key = "…"` gives in `line`.
fn given<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.match_indices(key).find_map(|(at, _)| {
        let before = &line[..at];
        if !(before.is_empty() || before.ends_with(['{', ',', ' ', '\t'])) {
            return None;
        }
        let rest = line[at + key.len()..].trim_start().strip_prefix('=')?;
        let rest = rest.trim_start().strip_prefix('"')?;
        rest.split_once('"').map(|(value, _)| value)
    })
}

/// A dependency a document pins: the line of its `rev`, the repository and the
/// `rev`.
type Pinned<'a> = (usize, String, &'a str);

/// Every dependency on a repository of the organization that `text` gives a
/// `rev`.
fn pinned(text: &str) -> Vec<Pinned<'_>> {
    let mut found = Vec::new();
    // What the lines of the table being read have given.
    let (mut repository, mut rev) = (None, None);
    for (number, line) in (1..).zip(text.lines()) {
        let start = line.trim_start();
        if (start.is_empty() || start.starts_with('[') || start.starts_with("```"))
            && let (Some(repository), Some((at, rev))) = (repository.take(), rev.take())
        {
            found.push((at, repository, rev));
        }
        let git = given(line, "git").and_then(|url| url.strip_prefix(ADDRESS));
        let git = git.map(named);
        let here = given(line, "rev").map(|rev| (number, rev));
        if line.contains('{') {
            if let (Some(git), Some((at, rev))) = (git, here) {
                found.push((at, git, rev));
            }
        } else {
            repository = git.or(repository);
            rev = here.or(rev);
        }
    }
    if let (Some(repository), Some((at, rev))) = (repository, rev) {
        found.push((at, repository, rev));
    }
    found
}

/// Holds every `rev` of the tracked documents to `commits`, the revisions the
/// lockfile has of each repository.
fn documents(tree: &dyn Tree, commits: &BTreeMap<String, BTreeSet<&str>>, report: &mut Report) {
    let files = match tree.tracked() {
        Ok(files) => files,
        Err(fault) => {
            report.findings.push(fault);
            return;
        }
    };
    let own = own(tree);
    let (mut compared, mut skipped) = (0, 0);
    for path in files.iter().filter(|path| path.ends_with(".md")) {
        let Some(text) = tree.read(path) else {
            report.findings.push(format!("{path} cannot be read"));
            continue;
        };
        for (line, repository, rev) in pinned(&text) {
            let locked = commits
                .get(&repository)
                .filter(|_| own.as_ref() != Some(&repository));
            let Some(locked) = locked else {
                skipped += 1;
                continue;
            };
            compared += 1;
            if rev.is_empty() || !locked.iter().any(|commit| commit.starts_with(rev)) {
                let wanted = locked.first().copied().unwrap_or_default();
                report.findings.push(format!(
                    "{path}:{line}: {repository} at rev \"{rev}\", Cargo.lock has {wanted}"
                ));
            }
        }
    }
    report.summary.push(format!(
        "check-revisions: {compared} rev(s) in *.md compared, {skipped} skipped"
    ));
}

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
    // The commits of each repository.
    let mut commits: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    for &(name, source) in packages.values() {
        names.entry(name).or_default().push(source);
        if let Some(rest) = source.strip_prefix(ORGANIZATION) {
            let repository = named(rest);
            let commit = rest.split_once('#').map_or("", |(_, commit)| commit);
            commits
                .entry(repository.clone())
                .or_default()
                .insert(commit);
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
    documents(tree, &commits, &mut report);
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

    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

    /// What the gate says of a README over a lockfile with tutti-units at
    /// [`COMMIT`], in a repository that names itself `own`.
    fn documented(own: &str, readme: &str) -> Report {
        let lock = package("tutti-units", &git("tutti-units", COMMIT));
        let manifest = format!("[workspace.package]\nrepository = \"{ADDRESS}{own}\"\n");
        check(&Memory(
            [
                ("Cargo.lock".to_owned(), lock),
                ("Cargo.toml".to_owned(), manifest),
                ("README.md".to_owned(), readme.to_owned()),
            ]
            .into(),
        ))
    }

    fn dependency(repository: &str, rev: &str) -> String {
        format!("a-crate = {{ git = \"{ADDRESS}{repository}\", rev = \"{rev}\" }}\n")
    }

    #[track_caller]
    fn counted(report: &Report, compared: usize, skipped: usize) {
        let line =
            format!("check-revisions: {compared} rev(s) in *.md compared, {skipped} skipped");
        assert!(report.summary.contains(&line), "{:?}", report.summary);
    }

    #[test]
    fn a_readme_at_the_revision_of_the_lockfile_passes() {
        for rev in [COMMIT, &COMMIT[..7]] {
            let report = documented("tutti-nothing", &dependency("tutti-units", rev));
            assert_eq!(report.findings, Vec::<String>::new());
            counted(&report, 1, 0);
        }
    }

    #[test]
    fn a_readme_at_another_revision_fails() {
        let readme = format!("text\n\n{}", dependency("tutti-units", "0123457"));
        assert_eq!(
            documented("tutti-nothing", &readme).findings,
            [format!(
                "README.md:3: tutti-units at rev \"0123457\", Cargo.lock has {COMMIT}"
            )]
        );
        let empty = documented("tutti-nothing", &dependency("tutti-units", ""));
        assert_eq!(empty.findings.len(), 1, "{:?}", empty.findings);
    }

    #[test]
    fn a_table_of_its_own_is_read() {
        let readme =
            format!("[dependencies.a-crate]\ngit = \"{ADDRESS}tutti-units.git\"\nrev = \"fff\"\n");
        assert_eq!(
            documented("tutti-nothing", &readme).findings,
            [format!(
                "README.md:3: tutti-units at rev \"fff\", Cargo.lock has {COMMIT}"
            )]
        );
    }

    #[test]
    fn a_repository_the_lockfile_has_not_and_the_repository_itself_are_skipped() {
        for (own, repository) in [
            ("tutti-nothing", "tutti-graph"),
            ("tutti-units", "tutti-units"),
        ] {
            let report = documented(own, &dependency(repository, "fff"));
            assert_eq!(report.findings, Vec::<String>::new());
            counted(&report, 0, 1);
        }
    }

    #[test]
    fn a_dependency_with_no_rev_is_not_counted() {
        let readme = format!("a-crate = {{ git = \"{ADDRESS}tutti-units\" }}\n");
        let report = documented("tutti-nothing", &readme);
        assert_eq!(report.findings, Vec::<String>::new());
        counted(&report, 0, 0);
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
