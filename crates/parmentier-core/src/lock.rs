// SPDX-License-Identifier: 0BSD
//! The lockfile, `parmentier.lock`: what the GitHub sources of each recipe
//! of a folder resolved to, so a build never asks GitHub again and works
//! offline. Sources pinned in the recipe (`path`, `url`, `google_drive`,
//! inline files) need no entry; inline files are never written to it.
use std::{
    collections::BTreeMap,
    fmt,
    io::Write,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{
    error::{self, ErrorKind, Result},
    fetch::github::GitBlob,
    hash::Sha256,
    plan::JobKey,
    recipe::source::{
        AssetPattern, Branch, Commit, GithubAsset, GithubFile, GithubTree, HttpsUrl, RepoName,
        RepoPath, Tag, TagRequest, TreeGlob,
    },
};

/// The lockfile's name, in the recipe's folder.
pub const LOCK_FILE: &str = "parmentier.lock";

/// The format this parmentier writes.
const VERSION: u32 = 1;

const HEADER: &str =
    "# Written by parmentier: `parm lock` adds what is missing, `parm update` resolves again.\n";

/// What one recipe's GitHub sources resolved to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Locked {
    pub(crate) assets: BTreeMap<GithubAsset, LockedAsset>,
    pub(crate) files: BTreeMap<GithubFile, LockedFile>,
    pub(crate) trees: BTreeMap<GithubTree, LockedTree>,
}

/// A release asset: the tag the request resolved to, the asset its name or
/// glob matched, and the file's SHA-256.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LockedAsset {
    pub tag: Tag,
    pub name: String,
    pub url: HttpsUrl,
    pub sha256: Sha256,
}

/// A file of a commit, as the commit records it, and its SHA-256.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LockedFile {
    pub blob: GitBlob,
    pub sha256: Sha256,
}

/// The files of a commit a glob matched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LockedTree {
    pub files: Vec<LockedTreeFile>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LockedTreeFile {
    pub path: String,
    pub blob: GitBlob,
    pub executable: bool,
    pub sha256: Sha256,
}

impl Locked {
    pub fn is_empty(&self) -> bool {
        self.assets.is_empty() && self.files.is_empty() && self.trees.is_empty()
    }

    /// Drops the entries of `jobs`, so they are resolved again.
    pub(crate) fn forget<'j>(&mut self, jobs: impl IntoIterator<Item = &'j JobKey>) {
        for job in jobs {
            match job {
                JobKey::Github(asset, _) => {
                    self.assets.remove(asset);
                }
                JobKey::GithubFile(file, _) => {
                    self.files.remove(file);
                }
                JobKey::GithubTree(tree) => {
                    self.trees.remove(tree);
                }
                _ => {}
            }
        }
    }

    /// One line per entry that differs in `newer`: added, removed, or
    /// resolved to something else.
    pub fn changes(&self, newer: &Self) -> Vec<String> {
        fn diff<K: Ord + fmt::Display, V: PartialEq>(
            old: &BTreeMap<K, V>,
            new: &BTreeMap<K, V>,
            moved: impl Fn(&V, &V) -> String,
            lines: &mut Vec<String>,
        ) {
            for (key, value) in new {
                match old.get(key) {
                    None => lines.push(format!("{key}: added")),
                    Some(before) if before != value => {
                        lines.push(format!("{key}: {}", moved(before, value)));
                    }
                    Some(_) => {}
                }
            }
            for key in old.keys().filter(|key| !new.contains_key(key)) {
                lines.push(format!("{key}: removed"));
            }
        }
        let mut lines = Vec::new();
        diff(
            &self.assets,
            &newer.assets,
            |before, after| {
                if before.name == after.name {
                    format!("{} → {}", before.tag, after.tag)
                } else {
                    format!(
                        "{} {} → {} {}",
                        before.tag, before.name, after.tag, after.name
                    )
                }
            },
            &mut lines,
        );
        diff(
            &self.files,
            &newer.files,
            |_, _| "changed".into(),
            &mut lines,
        );
        diff(
            &self.trees,
            &newer.trees,
            |before, after| format!("{} files → {} files", before.files.len(), after.files.len()),
            &mut lines,
        );
        lines
    }

    /// Adds `other`'s entries, which replace this one's.
    pub fn merge(&mut self, other: Self) {
        self.assets.extend(other.assets);
        self.files.extend(other.files);
        self.trees.extend(other.trees);
    }
}

/// Every recipe's entries, by the recipe's file name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LockFile {
    recipes: BTreeMap<String, Locked>,
}

impl LockFile {
    /// Reads the lockfile at `path`: none there is an empty one.
    pub fn read(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text)
                .map_err(|reason| ErrorKind::Lock(format!("{}: {reason}", path.display())).into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error::read(path, error)),
        }
    }

    pub fn parse(text: &str) -> std::result::Result<Self, String> {
        let raw: RawLockFile = toml::from_str(text).map_err(|error| error.to_string())?;
        if raw.version != VERSION {
            return Err(format!(
                "version {} is not {VERSION}, the one this parmentier reads",
                raw.version
            ));
        }
        let recipes = raw
            .recipe
            .into_iter()
            .map(|(name, recipe)| {
                recipe
                    .read()
                    .map(|locked| (name.clone(), locked))
                    .map_err(|reason| format!("recipe {name}: {reason}"))
            })
            .collect::<std::result::Result<_, String>>()?;
        Ok(Self { recipes })
    }

    /// The entries of the recipe named `name`.
    pub fn recipe(&self, name: &str) -> Locked {
        self.recipes.get(name).cloned().unwrap_or_default()
    }

    /// Replaces the entries of the recipe named `name`.
    pub fn set(&mut self, name: &str, locked: Locked) {
        if locked.is_empty() {
            self.recipes.remove(name);
        } else {
            self.recipes.insert(name.to_owned(), locked);
        }
    }

    pub fn to_toml(&self) -> String {
        let raw = RawLockFile {
            version: VERSION,
            recipe: self
                .recipes
                .iter()
                .map(|(name, locked)| (name.clone(), RawRecipe::write(locked)))
                .collect(),
        };
        // Plain strings, numbers and tables always serialize.
        let body = toml::to_string(&raw).unwrap_or_default();
        format!("{HEADER}{body}")
    }

    /// Writes the lockfile to `path` by renaming a full copy over it, so a
    /// failure never leaves half of one.
    pub fn write(&self, path: &Path) -> Result<()> {
        let folder = path.parent().unwrap_or(Path::new("."));
        let failed = |error| error::write(path, error);
        let mut file = tempfile::NamedTempFile::new_in(folder).map_err(failed)?;
        // The temporary file is private: the lock keeps its own mode, or
        // gets an ordinary file's.
        match std::fs::metadata(path) {
            Ok(metadata) => file
                .as_file()
                .set_permissions(metadata.permissions())
                .map_err(failed)?,
            Err(_) => {
                crate::sys::set_mode(file.path(), crate::archive::FILE_MODE).map_err(failed)?
            }
        }
        file.write_all(self.to_toml().as_bytes()).map_err(failed)?;
        file.as_file().sync_all().map_err(failed)?;
        file.persist(path)
            .map_err(|error| error::write(path, error.error))?;
        Ok(())
    }
}

/// Where the lockfile of a recipe at `recipe` goes, and the recipe's name in it.
pub fn beside(recipe: &Path) -> Option<(PathBuf, String)> {
    let name = recipe.file_name()?.to_str()?.to_owned();
    let folder = recipe.parent().unwrap_or(Path::new(""));
    Some((folder.join(LOCK_FILE), name))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawLockFile {
    version: u32,
    #[serde(default)]
    recipe: BTreeMap<String, RawRecipe>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawRecipe {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    github: Vec<RawAsset>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    github_file: Vec<RawFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    github_tree: Vec<RawTree>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawAsset {
    repo: String,
    tag: String,
    asset: String,
    resolved_tag: String,
    resolved_asset: String,
    url: String,
    sha256: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    repo: String,
    commit: String,
    path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    branch: Option<String>,
    blob: String,
    size: u64,
    sha256: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawTree {
    repo: String,
    commit: String,
    path: String,
    files: Vec<RawTreeFile>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawTreeFile {
    path: String,
    blob: String,
    size: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    executable: bool,
    sha256: String,
}

/// Reads one value through the type the recipe reads it with.
fn value<T: TryFrom<String>>(what: &str, text: String) -> std::result::Result<T, String> {
    T::try_from(text.clone()).map_err(|_| format!("invalid {what} {text:?}"))
}

fn sha256(text: String) -> std::result::Result<Sha256, String> {
    text.parse().map_err(|_| format!("invalid sha256 {text:?}"))
}

fn blob(text: &str, size: u64) -> std::result::Result<GitBlob, String> {
    let mut sha1 = [0; 20];
    hex::decode_to_slice(text, &mut sha1).map_err(|_| format!("invalid blob {text:?}"))?;
    Ok(GitBlob::new(sha1, size))
}

impl RawRecipe {
    fn read(self) -> std::result::Result<Locked, String> {
        let mut locked = Locked::default();
        for raw in self.github {
            let asset = GithubAsset {
                repo: value::<RepoName>("repo", raw.repo)?,
                tag: value::<TagRequest>("tag", raw.tag)?,
                asset: value::<AssetPattern>("asset", raw.asset)?,
            };
            let entry = LockedAsset {
                tag: value::<Tag>("tag", raw.resolved_tag)?,
                name: raw.resolved_asset,
                url: raw
                    .url
                    .parse()
                    .map_err(|_| format!("invalid url {:?}", raw.url))?,
                sha256: sha256(raw.sha256)?,
            };
            locked.assets.insert(asset, entry);
        }
        for raw in self.github_file {
            let file = GithubFile {
                repo: value::<RepoName>("repo", raw.repo)?,
                commit: value::<Commit>("commit", raw.commit)?,
                path: value::<RepoPath>("path", raw.path)?,
                branch: raw
                    .branch
                    .map(|branch| value::<Branch>("branch", branch))
                    .transpose()?,
            };
            let entry = LockedFile {
                blob: blob(&raw.blob, raw.size)?,
                sha256: sha256(raw.sha256)?,
            };
            locked.files.insert(file, entry);
        }
        for raw in self.github_tree {
            let tree = GithubTree {
                repo: value::<RepoName>("repo", raw.repo)?,
                commit: value::<Commit>("commit", raw.commit)?,
                path: value::<TreeGlob>("path", raw.path)?,
            };
            let files = raw
                .files
                .into_iter()
                .map(|file| {
                    Ok(LockedTreeFile {
                        blob: blob(&file.blob, file.size)?,
                        path: file.path,
                        executable: file.executable,
                        sha256: sha256(file.sha256)?,
                    })
                })
                .collect::<std::result::Result<_, String>>()?;
            locked.trees.insert(tree, LockedTree { files });
        }
        Ok(locked)
    }

    fn write(locked: &Locked) -> Self {
        Self {
            github: locked
                .assets
                .iter()
                .map(|(asset, entry)| RawAsset {
                    repo: asset.repo.to_string(),
                    tag: asset.tag.to_string(),
                    asset: asset.asset.to_string(),
                    resolved_tag: entry.tag.to_string(),
                    resolved_asset: entry.name.clone(),
                    url: entry.url.to_string(),
                    sha256: entry.sha256.hex(),
                })
                .collect(),
            github_file: locked
                .files
                .iter()
                .map(|(file, entry)| RawFile {
                    repo: file.repo.to_string(),
                    commit: file.commit.to_string(),
                    path: file.path.to_string(),
                    branch: file.branch.as_ref().map(ToString::to_string),
                    blob: hex::encode(entry.blob.sha1()),
                    size: entry.blob.size(),
                    sha256: entry.sha256.hex(),
                })
                .collect(),
            github_tree: locked
                .trees
                .iter()
                .map(|(tree, entry)| RawTree {
                    repo: tree.repo.to_string(),
                    commit: tree.commit.to_string(),
                    path: tree.path.to_string(),
                    files: entry
                        .files
                        .iter()
                        .map(|file| RawTreeFile {
                            path: file.path.clone(),
                            blob: hex::encode(file.blob.sha1()),
                            size: file.blob.size(),
                            executable: file.executable,
                            sha256: file.sha256.hex(),
                        })
                        .collect(),
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

    fn sample() -> Locked {
        let mut locked = Locked::default();
        locked.assets.insert(
            GithubAsset {
                repo: "CTCaer/hekate".to_owned().try_into().unwrap(),
                tag: "^6.5".to_owned().try_into().unwrap(),
                asset: "hekate_*.zip".to_owned().try_into().unwrap(),
            },
            LockedAsset {
                tag: "v6.5.6".to_owned().try_into().unwrap(),
                name: "hekate_ctcaer_6.5.6.zip".into(),
                url: "https://github.com/CTCaer/hekate/releases/download/v6.5.6/hekate_ctcaer_6.5.6.zip"
                    .parse()
                    .unwrap(),
                sha256: Sha256::of(b"zip"),
            },
        );
        locked.files.insert(
            GithubFile {
                repo: "o/r".to_owned().try_into().unwrap(),
                commit: COMMIT.to_owned().try_into().unwrap(),
                path: "a b/c.ini".to_owned().try_into().unwrap(),
                branch: Some("main".to_owned().try_into().unwrap()),
            },
            LockedFile {
                blob: GitBlob::new([7; 20], 3),
                sha256: Sha256::of(b"ini"),
            },
        );
        locked.trees.insert(
            GithubTree {
                repo: "o/r".to_owned().try_into().unwrap(),
                commit: COMMIT.to_owned().try_into().unwrap(),
                path: "d/**".to_owned().try_into().unwrap(),
            },
            LockedTree {
                files: vec![LockedTreeFile {
                    path: "d/x.sh".into(),
                    blob: GitBlob::new([9; 20], 2),
                    executable: true,
                    sha256: Sha256::of(b"sh"),
                }],
            },
        );
        locked
    }

    #[test]
    fn a_lockfile_reads_back_what_it_wrote() {
        let mut file = LockFile::default();
        file.set("settings.yml", sample());
        file.set("other.yml", Locked::default());
        let text = file.to_toml();
        assert!(text.starts_with(HEADER), "{text}");
        assert!(
            text.contains("[[recipe.\"settings.yml\".github]]"),
            "{text}"
        );
        assert!(!text.contains("other.yml"), "{text}");
        assert_eq!(LockFile::parse(&text).unwrap(), file);
    }

    #[test]
    fn a_lockfile_is_checked_like_a_recipe() {
        let text = LockFile {
            recipes: BTreeMap::from([("r.yml".to_owned(), sample())]),
        }
        .to_toml();
        let error = LockFile::parse(&text.replace("CTCaer/hekate", "not a repo")).unwrap_err();
        assert!(
            error.contains("recipe r.yml: invalid repo \"not a repo\""),
            "{error}"
        );
        let error = LockFile::parse(&text.replace("version = 1", "version = 2")).unwrap_err();
        assert!(error.contains("version 2 is not 1"), "{error}");
        let error = LockFile::parse(&format!("{text}\nextra = 1\n")).unwrap_err();
        assert!(error.contains("unknown field"), "{error}");
    }

    #[test]
    fn a_missing_lockfile_is_empty_and_writing_replaces_it() {
        let folder = tempfile::TempDir::new().unwrap();
        let path = folder.path().join(LOCK_FILE);
        assert_eq!(LockFile::read(&path).unwrap(), LockFile::default());
        let mut file = LockFile::default();
        file.set("a.yml", sample());
        file.write(&path).unwrap();
        assert_eq!(LockFile::read(&path).unwrap(), file);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&path), 0o644);
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            file.write(&path).unwrap();
            assert_eq!(mode(&path), 0o600, "a rewrite keeps the lock's mode");
        }
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_recipe_s_lock_sits_beside_it() {
        let (path, name) = beside(Path::new("devices/switch/settings.yml")).unwrap();
        assert_eq!(path, Path::new("devices/switch/parmentier.lock"));
        assert_eq!(name, "settings.yml");
    }
}
