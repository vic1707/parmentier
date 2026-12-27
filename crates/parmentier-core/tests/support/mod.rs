// SPDX-License-Identifier: 0BSD
//! Shared by the integration tests: fixtures and a build helper.
#![allow(clippy::unwrap_used, clippy::expect_used, dead_code)]

pub mod server;

use std::{
    collections::BTreeMap,
    fs,
    io::{Cursor, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

use parmentier_core::{Cache, Lock, Network, Observer, Options, Recipe, Report, Transport};
use tempfile::TempDir;
use zip::{ZipWriter, write::SimpleFileOptions};

/// A zip archive of `(name, bytes)`: a name ending with `/` is a folder.
pub fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in entries {
        if name.ends_with('/') {
            writer
                .add_directory(*name, SimpleFileOptions::default())
                .unwrap();
        } else {
            writer
                .start_file(*name, SimpleFileOptions::default().unix_permissions(0o644))
                .unwrap();
            writer.write_all(bytes).unwrap();
        }
    }
    writer.finish().unwrap().into_inner()
}

/// Records notices.
#[derive(Default)]
pub struct Notices(pub Mutex<Vec<String>>);

impl Observer for Notices {
    fn notice(&self, message: &str) {
        self.0.lock().unwrap().push(message.to_owned());
    }

    fn info(&self, message: &str) {
        self.0.lock().unwrap().push(format!("info: {message}"));
    }
}

/// A folder holding fixtures and the recipe's outputs.
pub struct Workspace {
    pub dir: TempDir,
    pub cache: Cache,
    pub notices: Notices,
}

impl Workspace {
    pub fn new() -> Self {
        Self {
            dir: TempDir::new().unwrap(),
            cache: Cache::temporary().unwrap(),
            notices: Notices::default(),
        }
    }

    /// Writes the fixture `name`, making its folders.
    pub fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }

    pub fn out(&self) -> PathBuf {
        self.dir.path().join("out")
    }

    /// Builds a target `t` holding `packages`, offline.
    pub fn build(&self, profile: &str, packages: &str) -> parmentier_core::Result<Report> {
        self.build_with("", profile, packages, &Network::Offline, None)
    }

    /// Builds with `limits`, a top-level `limits:` line, on posix.
    pub fn build_limited(&self, limits: &str, packages: &str) -> parmentier_core::Result<Report> {
        self.build_with(limits, "posix", packages, &Network::Offline, None)
    }

    pub fn build_online(
        &self,
        packages: &str,
        transport: &Transport,
    ) -> parmentier_core::Result<Report> {
        self.build_with("", "posix", packages, &Network::Online(transport), None)
    }

    /// Builds with a lock, online when `transport` is given.
    pub fn build_locked(
        &self,
        packages: &str,
        transport: Option<&Transport>,
        lock: Lock<'_>,
    ) -> parmentier_core::Result<Report> {
        let network = match transport {
            Some(transport) => Network::Online(transport),
            None => Network::Offline,
        };
        self.build_with("", "posix", packages, &network, Some(lock))
    }

    /// Builds the recipe `text`, offline: all its targets.
    pub fn build_text(&self, text: &str) -> parmentier_core::Result<Report> {
        let recipe = Recipe::parse(text)?;
        let options = Options {
            base: self.dir.path(),
            target: None,
            cache: &self.cache,
            network: Network::Offline,
            observer: &self.notices,
            lock: None,
        };
        parmentier_core::build(&recipe, &self.out(), &options)
    }

    /// The recipe of a target `t` holding `packages`.
    pub fn recipe(&self, packages: &str) -> Recipe {
        Recipe::parse(&Self::text("", "posix", packages)).unwrap()
    }

    fn text(limits: &str, profile: &str, packages: &str) -> String {
        let indented: String = packages
            .lines()
            .map(|line| format!("      {line}\n"))
            .collect();
        format!(
            "parmentier: 1\n{limits}\ntargets:\n  t:\n    profile: {profile}\n    packages:\n{indented}"
        )
    }

    fn build_with(
        &self,
        limits: &str,
        profile: &str,
        packages: &str,
        network: &Network<'_>,
        lock: Option<Lock<'_>>,
    ) -> parmentier_core::Result<Report> {
        let recipe = Recipe::parse(&Self::text(limits, profile, packages))?;
        let out = self.out();
        let options = Options {
            base: self.dir.path(),
            target: Some("t"),
            cache: &self.cache,
            network: match network {
                Network::Offline => Network::Offline,
                Network::Online(transport) => Network::Online(transport),
            },
            observer: &self.notices,
            lock,
        };
        parmentier_core::build(&recipe, &out, &options)
    }

    /// The build's error, which must happen, with nothing left behind.
    pub fn fails(&self, profile: &str, packages: &str) -> String {
        let error = self
            .build(profile, packages)
            .expect_err("the build must fail")
            .to_string();
        assert!(!self.out().exists(), "the output exists after a failure");
        let leftovers: Vec<_> = fs::read_dir(self.dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name.to_string_lossy().starts_with(".parmentier"))
            .collect();
        assert!(leftovers.is_empty(), "staging left behind: {leftovers:?}");
        error
    }
}

/// A path's permission bits, or 0 where the system keeps none (Windows).
pub fn mode_of(metadata: &fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        metadata.permissions().mode() & 0o7777
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        0
    }
}

/// `mode` as a snapshot reads it on this system: 0 where none is kept.
pub fn mode(mode: u32) -> u32 {
    if cfg!(unix) { mode } else { 0 }
}

/// `path` under `root`, with `/` between its parts on every system.
fn relative(path: &Path, root: &Path) -> String {
    let parts: Vec<_> = path
        .strip_prefix(root)
        .unwrap()
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect();
    parts.join("/")
}

/// Every path under `root`: a file's bytes (none for a folder), and its mode.
pub fn snapshot(root: &Path) -> BTreeMap<String, (Option<Vec<u8>>, u32)> {
    let mut snapshot = BTreeMap::new();
    let mut pending = vec![root.to_owned()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let metadata = fs::symlink_metadata(&path).unwrap();
            let relative = relative(&path, root);
            let mode = mode_of(&metadata);
            if metadata.is_dir() {
                pending.push(path);
                snapshot.insert(relative, (None, mode));
            } else {
                snapshot.insert(relative, (Some(fs::read(&path).unwrap()), mode));
            }
        }
    }
    snapshot
}

/// The files of a snapshot, by path.
pub fn files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    snapshot(root)
        .into_iter()
        .filter_map(|(path, (bytes, _))| bytes.map(|bytes| (path, bytes)))
        .collect()
}
