//! The files a gate reads, so that a gate is a pure function of them.

use std::path::{Path, PathBuf};

/// A source tree, named by `/`-separated paths relative to its root.
pub(crate) trait Tree {
    /// Every file under `dir`, at any depth, in order. Build output (`target`) is left out.
    fn files(&self, dir: &str) -> Vec<String>;

    /// The text of the file at `path`, or `None` when there is no such file or it is not UTF-8.
    fn read(&self, path: &str) -> Option<String>;

    /// Every file git tracks, in order.
    ///
    /// # Errors
    ///
    /// Why the files cannot be listed.
    fn tracked(&self) -> Result<Vec<String>, String>;
}

/// The tree on disk.
pub(crate) struct Disk {
    root: PathBuf,
}

impl Disk {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self { root }
    }

    fn walk(&self, dir: &str, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(self.root.join(Path::new(dir))) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let path = format!("{dir}/{name}");
            match entry.file_type() {
                Ok(kind) if kind.is_dir() && name != "target" => self.walk(&path, out),
                Ok(kind) if kind.is_file() => out.push(path),
                _ => {}
            }
        }
    }
}

impl Tree for Disk {
    fn files(&self, dir: &str) -> Vec<String> {
        let mut out = Vec::new();
        self.walk(dir, &mut out);
        out.sort();
        out
    }

    fn read(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(self.root.join(path)).ok()
    }

    fn tracked(&self) -> Result<Vec<String>, String> {
        let listing = std::process::Command::new("git")
            .arg("-C")
            .arg(&self.root)
            .args(["ls-files", "-z"])
            .output()
            .map_err(|fault| format!("git ls-files did not start: {fault}"))?;
        if !listing.status.success() {
            let fault = String::from_utf8_lossy(&listing.stderr);
            return Err(format!("git ls-files failed: {}", fault.trim()));
        }
        Ok(listing
            .stdout
            .split(|&byte| byte == 0)
            .filter(|path| !path.is_empty())
            .map(|path| String::from_utf8_lossy(path).into_owned())
            .collect())
    }
}

/// A tree made of the files a test gives it.
#[cfg(test)]
pub(crate) struct Memory(pub(crate) std::collections::BTreeMap<String, String>);

#[cfg(test)]
impl Tree for Memory {
    fn files(&self, dir: &str) -> Vec<String> {
        let prefix = format!("{dir}/");
        self.0
            .keys()
            .filter(|path| path.starts_with(&prefix))
            .cloned()
            .collect()
    }

    fn read(&self, path: &str) -> Option<String> {
        self.0.get(path).cloned()
    }

    fn tracked(&self) -> Result<Vec<String>, String> {
        Ok(self.0.keys().cloned().collect())
    }
}
