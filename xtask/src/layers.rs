//! `check-layers`: dependencies between the workspace's crates go one way.
//!
//! The one list is the table of crates in `CONTRIBUTING.md`, a level for each published
//! crate. Every normal, build and optional dependency of a published crate on a
//! member of the workspace (target-specific ones too) points to a lower level, so
//! nothing published depends on an unpublished member. A dev-dependency may go
//! anywhere. A crate's level is one above the highest of the crates it depends on
//! so, an optional one too (0 if none).

use std::collections::{BTreeMap, BTreeSet};

use crate::Report;
use crate::toml::{self, Entry, Value};
use crate::tree::Tree;

/// A dependency of a crate that is not a dev-dependency.
struct Dependency {
    name: String,
    build: bool,
    optional: bool,
}

struct Member {
    published: bool,
    dependencies: Vec<Dependency>,
}

pub(crate) fn check(tree: &dyn Tree) -> Report {
    let mut report = Report::default();
    let members = members(tree, &mut report.findings);
    let levels = table(tree, &mut report.findings);
    let published = members.values().filter(|m| m.published).count();
    if published == 0 {
        report
            .findings
            .push("the workspace has no published crate".to_owned());
    }

    for name in levels.keys() {
        if !members.get(name).is_some_and(|m| m.published) {
            report.findings.push(format!(
                "{name} is in the CONTRIBUTING table and is not a published crate here"
            ));
        }
    }
    for (name, member) in members.iter().filter(|(_, m)| m.published) {
        let Some(&own) = levels.get(name) else {
            report
                .findings
                .push(format!("{name} has no row in the CONTRIBUTING table"));
            continue;
        };
        let mut highest = None;
        let mut wrong = false;
        for dependency in &member.dependencies {
            if !members.contains_key(&dependency.name) {
                continue;
            }
            let how = [
                (dependency.optional, " [optional]"),
                (dependency.build, " [build]"),
            ];
            let how: String = how.iter().filter(|(is, _)| *is).map(|(_, s)| *s).collect();
            let other = &dependency.name;
            match levels.get(other) {
                None => report
                    .findings
                    .push(format!("{name} depends on {other}, which has no level{how}")),
                Some(&theirs) if theirs >= own => report.findings.push(format!(
                    "{name} (level {own}) depends on {other} (level {theirs}){how}: a dependency goes to a lower level"
                )),
                Some(&theirs) => {
                    highest = highest.max(Some(theirs));
                    continue;
                }
            }
            wrong = true;
        }
        let computed = highest.map_or(0, |h| h + 1);
        if !wrong && own != computed {
            report.findings.push(format!(
                "{name} is at level {own} in the CONTRIBUTING table; its dependencies put it at level {computed}"
            ));
        }
    }
    report
        .summary
        .push(format!("check-layers: {published} published crates"));
    report
}

/// The level of each crate, from the rows `| N | [`name`](crates/name) | .. |`.
fn table(tree: &dyn Tree, findings: &mut Vec<String>) -> BTreeMap<String, u32> {
    let mut levels = BTreeMap::new();
    let contributing = tree.read("CONTRIBUTING.md").unwrap_or_default();
    for row in contributing.lines() {
        let mut cells = row.split('|').map(str::trim);
        let (Some(""), Some(level), Some(link)) = (cells.next(), cells.next(), cells.next()) else {
            continue;
        };
        let name = link
            .strip_prefix("[`")
            .and_then(|rest| rest.split_once("`](crates/"))
            .map(|(name, _)| name);
        let (Ok(level), Some(name)) = (level.parse(), name) else {
            continue;
        };
        if levels.insert(name.to_owned(), level).is_some() {
            findings.push(format!(
                "{name} has more than one row in the CONTRIBUTING table"
            ));
        }
    }
    levels
}

/// The members of the workspace, by package name.
fn members(tree: &dyn Tree, findings: &mut Vec<String>) -> BTreeMap<String, Member> {
    let root = manifest(tree, "Cargo.toml", findings);
    let globs: Vec<&str> = root
        .iter()
        .filter(|e| e.path == ["workspace", "members"])
        .filter_map(|e| match &e.value {
            Value::Array(items) => Some(items),
            _ => None,
        })
        .flatten()
        .filter_map(text)
        .collect();

    let mut manifests = BTreeSet::new();
    for glob in globs {
        match glob.strip_suffix("/*") {
            Some(dir) => manifests.extend(tree.files(dir).into_iter().filter(|path| {
                path.strip_prefix(dir)
                    .and_then(|p| p.strip_suffix("/Cargo.toml"))
                    .is_some_and(|p| p.len() > 1 && !p[1..].contains('/'))
            })),
            None => {
                manifests.insert(format!("{glob}/Cargo.toml"));
            }
        }
    }

    let mut members = BTreeMap::new();
    for path in manifests {
        let entries = manifest(tree, &path, findings);
        let value = |key: &[&str]| entries.iter().find(|e| e.path == key).map(|e| &e.value);
        let Some(name) = value(&["package", "name"]).and_then(text) else {
            findings.push(format!("{path} names no package"));
            continue;
        };
        let published = match value(&["package", "publish"]) {
            Some(Value::Bool(publish)) => *publish,
            Some(Value::Array(registries)) => !registries.is_empty(),
            _ => true,
        };
        let member = Member {
            published,
            dependencies: dependencies(&entries, &root),
        };
        members.insert(name.to_owned(), member);
    }
    members
}

fn manifest(tree: &dyn Tree, path: &str, findings: &mut Vec<String>) -> Vec<Entry> {
    let Some(text) = tree.read(path) else {
        findings.push(format!("{path} cannot be read"));
        return Vec::new();
    };
    toml::parse(&text).unwrap_or_else(|fault| {
        findings.push(format!("{path}: {fault}"));
        Vec::new()
    })
}

fn text(value: &Value) -> Option<&str> {
    match value {
        Value::Text(text) => Some(text),
        _ => None,
    }
}

/// The normal and build dependencies of a manifest, by the package each one names.
fn dependencies(entries: &[Entry], root: &[Entry]) -> Vec<Dependency> {
    // Whether it is a build dependency and its key in the table, to the keys under it.
    let mut found: BTreeMap<(bool, &str), Vec<(&str, &Value)>> = BTreeMap::new();
    for entry in entries {
        let mut path = entry.path.iter().map(String::as_str);
        let mut table = path.next();
        if table == Some("target") {
            path.next();
            table = path.next();
        }
        let build = match table {
            Some("dependencies") => false,
            Some("build-dependencies") => true,
            _ => continue,
        };
        let Some(key) = path.next() else { continue };
        let fields = found.entry((build, key)).or_default();
        if let Some(field) = path.next() {
            fields.push((field, &entry.value));
        }
    }
    found
        .into_iter()
        .map(|((build, key), fields)| {
            let field = |name: &str| fields.iter().find(|(f, _)| *f == name).map(|(_, v)| *v);
            let inherited = field("workspace") == Some(&Value::Bool(true));
            let package = if inherited {
                root.iter()
                    .find(|e| e.path == ["workspace", "dependencies", key, "package"])
                    .map(|e| &e.value)
            } else {
                field("package")
            };
            Dependency {
                name: package.and_then(text).unwrap_or(key).to_owned(),
                build,
                optional: field("optional") == Some(&Value::Bool(true)),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::Memory;

    const ROOT: &str = concat!(
        "[workspace]\nmembers = [\"crates/*\", \"testing/*\"]\n",
        "[workspace.dependencies]\n",
        "low = { path = \"crates/low\" }\n",
        "other-name = { path = \"crates/low\", package = \"low\" }\n",
    );

    const CONTRIBUTING: &str = concat!(
        "| Level | Crate | What it is |\n|---|---|---|\n",
        "| 0 | [`low`](crates/low) | the low one |\n",
        "| 1 | [`high`](crates/high) | the high one |\n",
    );

    /// Two crates, `high` on `low`, and an unpublished `rig`; `high` adds `extra` to its
    /// manifest and `low` adds `low_extra`.
    fn tree(low_extra: &str, extra: &str, contributing: &str) -> Memory {
        let low = format!("[package]\nname = \"low\"\n{low_extra}");
        let high = format!(
            "[package]\nname = \"high\"\n[dependencies]\nlow.workspace = true\nserde = \"1\"\n{extra}"
        );
        let rig = "[package]\nname = \"rig\"\npublish = false\n[dependencies]\nhigh = { path = \"../../crates/high\" }\n";
        Memory(
            [
                ("Cargo.toml", ROOT),
                ("CONTRIBUTING.md", contributing),
                ("crates/low/Cargo.toml", &low),
                ("crates/high/Cargo.toml", &high),
                ("testing/rig/Cargo.toml", rig),
            ]
            .into_iter()
            .map(|(path, text)| (path.to_owned(), text.to_owned()))
            .collect(),
        )
    }

    fn findings(low_extra: &str, extra: &str, contributing: &str) -> Vec<String> {
        check(&tree(low_extra, extra, contributing)).findings
    }

    #[test]
    fn dependencies_that_go_down_and_a_dev_dependency_that_goes_up_pass() {
        let up = "[dev-dependencies]\nhigh = { path = \"../high\" }\nrig = { path = \"../../testing/rig\" }\n";
        assert_eq!(findings(up, "", CONTRIBUTING), Vec::<String>::new());
    }

    #[test]
    fn a_dependency_that_goes_up_fails_in_every_kind_of_table() {
        for (table, how) in [
            ("[dependencies]", ""),
            ("[build-dependencies]", " [build]"),
            ("[target.'cfg(unix)'.dependencies]", ""),
            ("[target.'cfg(unix)'.build-dependencies]", " [build]"),
        ] {
            let up = format!("{table}\nhigh = {{ path = \"../high\" }}\n");
            assert_eq!(
                findings(&up, "", CONTRIBUTING),
                [format!(
                    "low (level 0) depends on high (level 1){how}: a dependency goes to a lower level"
                )],
                "{table}"
            );
        }
    }

    #[test]
    fn a_renamed_dependency_is_read_by_its_package() {
        for up in [
            "[dependencies]\nalias = { path = \"../high\", package = \"high\" }\n",
            "[dependencies.alias]\npath = \"../high\"\npackage = \"high\"\n",
        ] {
            assert_eq!(findings(up, "", CONTRIBUTING).len(), 1, "{up}");
        }
        // Renamed in the root, taken with `workspace = true`: it is `low`, so `high` stays at 1.
        let inherited = "other-name.workspace = true\n";
        assert_eq!(findings("", inherited, CONTRIBUTING), Vec::<String>::new());
    }

    #[test]
    fn a_published_crate_on_an_unpublished_one_fails() {
        let up = "[dependencies]\nrig = { path = \"../../testing/rig\" }\n";
        assert_eq!(
            findings(up, "", CONTRIBUTING),
            ["low depends on rig, which has no level"]
        );
    }

    #[test]
    fn an_optional_dependency_goes_down_and_raises_the_level() {
        let flat = CONTRIBUTING.replace("| 1 | [`high`]", "| 0 | [`high`]");
        let mut tree = tree("", "", &flat);
        tree.0.insert(
            "crates/high/Cargo.toml".to_owned(),
            "[package]\nname = \"high\"\n[dependencies]\nlow = { workspace = true, optional = true }\n"
                .to_owned(),
        );
        assert_eq!(
            check(&tree).findings,
            [
                "high (level 0) depends on low (level 0) [optional]: a dependency goes to a lower level"
            ]
        );
        tree.0
            .insert("CONTRIBUTING.md".to_owned(), CONTRIBUTING.to_owned());
        assert_eq!(check(&tree).findings, Vec::<String>::new());
    }

    #[test]
    fn the_table_names_each_published_crate_once_at_its_level() {
        let cases = [
            (
                CONTRIBUTING.replace("| 1 | [`high`]", "| 2 | [`high`]"),
                "high is at level 2 in the CONTRIBUTING table; its dependencies put it at level 1",
            ),
            (
                CONTRIBUTING.replace("| 0 | [`low`](crates/low) | the low one |\n", ""),
                "low has no row in the CONTRIBUTING table",
            ),
            (
                format!("{CONTRIBUTING}| 1 | [`gone`](crates/gone) | |\n"),
                "gone is in the CONTRIBUTING table and is not a published crate here",
            ),
            (
                format!("{CONTRIBUTING}| 1 | [`high`](crates/high) | |\n"),
                "high has more than one row in the CONTRIBUTING table",
            ),
        ];
        for (contributing, finding) in cases {
            let found = findings("", "", &contributing);
            assert!(found.iter().any(|f| f == finding), "{finding}: {found:?}");
        }
    }

    #[test]
    fn a_tree_with_nothing_to_check_or_that_cannot_be_read_fails() {
        let unpublished = [
            ("Cargo.toml", ROOT),
            (
                "testing/rig/Cargo.toml",
                "[package]\nname = \"rig\"\npublish = false\n",
            ),
        ]
        .map(|(path, text)| (path.to_owned(), text.to_owned()));
        assert_eq!(
            check(&Memory(unpublished.into())).findings,
            ["the workspace has no published crate"]
        );
        assert!(!check(&Memory(Default::default())).findings.is_empty());
        assert_eq!(
            findings("not toml\n", "", CONTRIBUTING)[0],
            "crates/low/Cargo.toml: line 3 is not TOML this reads"
        );
    }
}
