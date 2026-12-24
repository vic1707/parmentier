// SPDX-License-Identifier: 0BSD
//! A card: a folder that one target's tree is synced to, such as a mounted SD
//! card. Its manifest records what the last sync placed, so the next one
//! tells the recipe's changes from the card's.
//!
//! Each file is compared three ways: the tree the recipe builds now, the
//! manifest (the last state the recipe and the card agreed on), and the card.
//! Files the manifest does not own and the tree does not want are never
//! read, and touched only when asked: [`Look::untracked`] lists them, and
//! [`Comparison::sync`] prunes them.
//!
//! A text file changed both by the recipe and on the card is merged line by
//! line, with the recipe's version the last sync placed as the ancestor: the
//! card keeps those versions, for text files up to [`TEXT_LIMIT`].
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use serde::{Deserialize, Serialize};

use crate::{
    Built, Locked, Observer, Options,
    blob::{Blob, Readers},
    error::{ErrorKind, Result, read, write},
    hash::{Hashed, Sha256},
    profile::Profile,
    recipe::{
        Name, Recipe,
        path::{CardGlob, TreePath, card_glob},
    },
    sys,
    tree::{Owner, Tree},
};

/// The manifest's folder, at the card's root.
pub const FOLDER: &str = ".parmentier";
/// The manifest's name, in [`FOLDER`].
pub const MANIFEST: &str = "manifest.json";
/// The recipe's text files the last sync placed, by SHA-256, in [`FOLDER`]:
/// the ancestors of a merge.
pub const TEXTS: &str = "texts.json.xz";
/// The largest text file a sync keeps for merging, in bytes.
pub const TEXT_LIMIT: u64 = 64 * 1024;
const VERSION: u32 = 1;

/// The recipe's text files the last sync placed, as stored.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Texts {
    /// The format's version: 1.
    parmentier: u32,
    #[serde(default)]
    texts: BTreeMap<Sha256, String>,
}

/// What the last sync placed on the card, as stored.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    /// The manifest format's version: 1.
    parmentier: u32,
    /// The recipe's target the card holds.
    target: Name,
    /// The identity of the build last synced.
    identity: Sha256,
    #[serde(default)]
    packages: BTreeMap<Name, PackageRecord>,
    /// The tree's folders, by path, and the package that made each.
    #[serde(default)]
    folders: BTreeMap<String, Name>,
    /// The tree's files, by path.
    #[serde(default)]
    files: BTreeMap<String, FileRecord>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PackageRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    part: Option<Name>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<String>,
}

/// A file the recipe placed, and what the card held after the sync.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FileRecord {
    package: Name,
    /// The recipe's file.
    sha256: Sha256,
    mode: u32,
    /// The card's file's size and time when the sync left it, to skip reading
    /// it again while they stay the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    modified: Option<u64>,
    /// The card's own version, kept instead of the recipe's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kept: Option<Kept>,
}

/// A card's version of a file that a sync kept instead of the recipe's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kept {
    /// The file was removed from the card.
    Removed,
    /// The card holds another file.
    Changed(Sha256),
}

impl FileRecord {
    /// What the card held after the last sync.
    fn on_card(&self) -> Option<Sha256> {
        match self.kept {
            None => Some(self.sha256),
            Some(Kept::Changed(sha256)) => Some(sha256),
            Some(Kept::Removed) => None,
        }
    }
}

/// Which side a conflict is settled for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, derive_more::Display)]
pub enum Side {
    #[display("recipe")]
    Recipe,
    #[display("card")]
    Card,
}

/// How to settle conflicts: all of them, or the one at a path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Take {
    All(Side),
    Path(Side, TreePath),
}

/// What happens to a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// The card holds the recipe's file, or a version kept before.
    Same,
    /// The card held the recipe's file without the manifest owning it: it is
    /// owned from now on.
    Adopted,
    Added,
    Replaced,
    /// The recipe dropped the file.
    Removed,
    /// Changed on the card only: kept.
    KeptChanged,
    /// Removed from the card only: left removed.
    KeptRemoved,
    /// Changed by the recipe and on the card, on lines apart: both changes
    /// are kept, merged.
    Merged,
    /// Left as the card has it, and said, unless settled for the recipe.
    Conflict(Conflict),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, derive_more::Display)]
pub enum Conflict {
    /// The recipe and the card both changed it since the last sync, and no
    /// merge holds both: the same lines changed, or the file is not text.
    #[display("changed by the recipe and on the card")]
    BothChanged,
    /// The recipe dropped it, and the card changed it.
    #[display("dropped by the recipe, changed on the card")]
    DroppedChanged,
    /// A file the recipe did not place is where the recipe places one.
    #[display("another file is on the card")]
    NotOwned,
}

/// One file of the tree or of the manifest, compared with the card.
#[derive(Clone, Debug)]
pub struct FileState {
    /// As the tree spells it, or else the manifest.
    pub path: TreePath,
    /// The package that places it now, or else the one that placed it.
    pub owner: Owner,
    pub state: State,
    /// The side a conflict was settled for.
    pub settled: Option<Side>,
    wanted: Option<Wanted>,
    card: Option<CardFile>,
    /// The merge of the card's changes and the recipe's.
    merged: Option<(Vec<u8>, Sha256)>,
}

/// A path as the tree and the manifest spell it.
#[derive(Default)]
struct Paths {
    tree: Option<TreePath>,
    recorded: Option<(TreePath, FileRecord)>,
}

/// The recipe's file.
#[derive(Clone, Debug)]
struct Wanted {
    blob: Blob,
    sha256: Sha256,
    mode: u32,
}

/// A file on the card.
#[derive(Clone, Copy, Debug)]
struct CardFile {
    sha256: Sha256,
    size: u64,
    modified: Option<u64>,
}

/// What a sync does to a file, conflicts settled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Adopted,
    Added,
    Replaced,
    Removed,
    /// The card's changes and the recipe's, merged.
    Merged,
    /// Left as the card has it.
    Kept,
    /// A conflict not settled: left as the card has it.
    Conflict,
}

impl FileState {
    /// What a sync does to the file: none when the card already holds it.
    pub fn change(&self) -> Option<Change> {
        Some(match (self.state, self.settled) {
            // Settled for the recipe: a conflict, or forced.
            (_, Some(Side::Recipe)) => match (&self.wanted, &self.card) {
                (Some(_), Some(_)) => Change::Replaced,
                (Some(_), None) => Change::Added,
                (None, _) => Change::Removed,
            },
            (State::Same, _) => return None,
            (State::Adopted, _) => Change::Adopted,
            (State::Added, _) => Change::Added,
            (State::Replaced, _) => Change::Replaced,
            (State::Removed, _) => Change::Removed,
            (State::Merged, None) => Change::Merged,
            (State::KeptChanged | State::KeptRemoved, _)
            | (State::Conflict(_) | State::Merged, Some(Side::Card)) => Change::Kept,
            (State::Conflict(_), None) => Change::Conflict,
        })
    }

    /// What a sync writes for a merged file: the card's changes and the
    /// recipe's.
    pub fn merged(&self) -> Option<&[u8]> {
        self.merged.as_ref().map(|(bytes, _)| bytes.as_slice())
    }
}

/// How much of the card a comparison reads.
#[derive(Clone, Copy, Debug, Default)]
pub struct Look {
    /// Reads every file of the tree or the manifest, even one whose size and
    /// time say it is as the last sync left it.
    pub verify: bool,
    /// Walks the whole card for the files and folders neither the tree, the
    /// manifest nor the target's `ignore` know.
    pub untracked: bool,
}

/// A file or an empty folder on the card that the recipe does not place, no
/// sync recorded, and the target's `ignore` does not cover.
#[derive(Clone, Debug)]
pub struct Untracked {
    /// As the card spells it, from its root: `/a/b.txt`, or `/a/` for a
    /// folder.
    pub path: String,
    pub folder: bool,
    on_card: PathBuf,
}

impl Untracked {
    /// Where it is on the card.
    pub fn on_card(&self) -> &Path {
        &self.on_card
    }
}

/// How many files a sync changed, or would.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    pub added: usize,
    pub replaced: usize,
    pub removed: usize,
    /// Kept as the card has them: changed or removed on the card only, or
    /// settled for the card.
    pub kept: usize,
    pub adopted: usize,
    /// Changed on both sides, on lines apart: merged.
    pub merged: usize,
    pub conflicts: usize,
    /// Untracked files and empty folders, when looked for: a pruning sync
    /// removes them.
    pub untracked: usize,
}

/// A target's tree compared with a card.
pub struct Comparison {
    card: PathBuf,
    target: Name,
    profile: Profile,
    identity: Sha256,
    tree: Tree,
    readers: Readers,
    /// The packages, in the order the recipe places them, then those only
    /// the manifest knows.
    owners: Vec<Owner>,
    versions: BTreeMap<Name, (Option<String>, Option<String>)>,
    packages: BTreeMap<Name, PackageRecord>,
    old: Option<Manifest>,
    /// The recipe's text files the last sync placed.
    texts: BTreeMap<Sha256, String>,
    files: Vec<FileState>,
    /// None when not looked for.
    untracked: Option<Vec<Untracked>>,
    locked: Locked,
}

/// Builds the recipe's tree for the card at `card`, and compares the two.
/// `options.target` names the target, or else the one the card was synced
/// from, or else the recipe's only one. `look` says how much of the card is
/// read.
pub fn compare<G>(
    recipe: &Recipe<G>,
    card: &Path,
    options: &Options<'_>,
    look: Look,
) -> Result<Comparison> {
    let metadata = fs::metadata(card).map_err(|error| read(card, error))?;
    if !metadata.is_dir() {
        return Err(ErrorKind::Card(format!("{} is not a folder", card.display())).into());
    }
    let old = Manifest::read(card)?;
    let texts = Texts::read(card)?;
    let target = match (options.target, &old, recipe.targets.as_slice()) {
        (Some(target), Some(old), _) if old.target.as_str() != target => {
            return Err(ErrorKind::Card(format!(
                "the card holds the target {}, not {target}",
                old.target
            ))
            .into());
        }
        (Some(target), _, _) => target.to_owned(),
        (None, Some(old), _) => old.target.to_string(),
        (None, None, [only]) => only.key.to_string(),
        (None, None, _) => {
            return Err(ErrorKind::Card(
                "the recipe has several targets: name the card's with --target".into(),
            )
            .into());
        }
    };
    let options = Options {
        target: Some(&target),
        lock: options.lock,
        network: match &options.network {
            crate::Network::Offline => crate::Network::Offline,
            crate::Network::Online(transport) => crate::Network::Online(transport),
        },
        ..*options
    };
    let Built {
        identity,
        locked,
        mut readers,
        targets,
    } = crate::trees(recipe, &options)?;
    let Some((plan, tree)) = targets.into_iter().next() else {
        return Err(ErrorKind::Card(format!("the recipe has no target {target}")).into());
    };
    options.observer.progress("reading the card");
    let mut packages = BTreeMap::new();
    let mut versions = BTreeMap::new();
    let mut owners = Vec::new();
    for package in &plan.packages {
        packages.insert(
            package.name.clone(),
            PackageRecord {
                part: package.part.clone(),
                version: package.version.clone(),
            },
        );
        owners.push(package.owner());
    }
    for (name, record) in old.iter().flat_map(|old| &old.packages) {
        let new = packages.get(name).and_then(|new| new.version.clone());
        versions.insert(name.clone(), (record.version.clone(), new));
        if !packages.contains_key(name) {
            owners.push(Owner {
                part: record.part.clone(),
                package: name.clone(),
            });
        }
    }
    for (name, record) in &packages {
        versions
            .entry(name.clone())
            .or_insert((None, record.version.clone()));
    }
    let mut comparison = Comparison {
        card: card.to_owned(),
        target: plan.name.clone(),
        profile: plan.profile,
        identity,
        tree,
        readers: Readers::default(),
        owners,
        versions,
        packages,
        old,
        texts,
        files: Vec::new(),
        untracked: None,
        locked,
    };
    comparison.files = comparison.states(&mut readers, look.verify)?;
    comparison.readers = readers;
    if look.untracked {
        options.observer.progress("looking for untracked files");
        comparison.untracked = Some(comparison.walk(&plan.ignore)?);
    }
    Ok(comparison)
}

impl Manifest {
    fn path(card: &Path) -> PathBuf {
        card.join(FOLDER).join(MANIFEST)
    }

    /// The card's manifest, or none for a card never synced.
    fn read(card: &Path) -> Result<Option<Self>> {
        let path = Self::path(card);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(read(&path, error)),
        };
        let damaged = |reason: String| {
            ErrorKind::Card(format!(
                "{} is damaged: {reason}. Remove it to sync the card as one never synced",
                path.display()
            ))
        };
        let manifest: Self =
            serde_json::from_str(&text).map_err(|error| damaged(error.to_string()))?;
        if manifest.parmentier != VERSION {
            return Err(damaged(format!(
                "its version is {}, not {VERSION}",
                manifest.parmentier
            ))
            .into());
        }
        for (path, record) in &manifest.files {
            TreePath::parse(path).map_err(damaged)?;
            if !manifest.packages.contains_key(&record.package) {
                return Err(damaged(format!("{path} names no package of it")).into());
            }
        }
        for path in manifest.folders.keys() {
            TreePath::parse(path).map_err(damaged)?;
        }
        Ok(Some(manifest))
    }

    /// Writes the manifest. On `fat`, without macOS's `._` files.
    fn write(&self, card: &Path, fat: bool) -> Result<()> {
        let mut text = serde_json::to_string_pretty(self)
            .map_err(|error| ErrorKind::Card(error.to_string()))?;
        text.push('\n');
        if fs::read_to_string(Self::path(card)).is_ok_and(|old| old == text) {
            return Ok(());
        }
        write_kept(card, MANIFEST, text.as_bytes(), fat)
    }
}

impl Texts {
    fn path(card: &Path) -> PathBuf {
        card.join(FOLDER).join(TEXTS)
    }

    /// The texts the last sync kept: none on a card never synced, or synced
    /// before texts were kept.
    fn read(card: &Path) -> Result<BTreeMap<Sha256, String>> {
        let path = Self::path(card);
        let file = match fs::File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(error) => return Err(read(&path, error)),
        };
        let damaged = |reason: String| {
            ErrorKind::Card(format!(
                "{} is damaged: {reason}. Remove it: the next sync writes it again, and merges nothing until then",
                path.display()
            ))
        };
        let texts: Self = serde_json::from_reader(io::BufReader::new(lzma_rust2::XzReader::new(
            io::BufReader::new(file),
            true,
        )))
        .map_err(|error| damaged(error.to_string()))?;
        if texts.parmentier != VERSION {
            return Err(damaged(format!(
                "its version is {}, not {VERSION}",
                texts.parmentier
            ))
            .into());
        }
        Ok(texts.texts)
    }

    /// Writes the texts, xz-compressed. On `fat`, without macOS's `._` files.
    fn write(self, card: &Path, fat: bool) -> Result<()> {
        let path = Self::path(card);
        let json = serde_json::to_vec(&self).map_err(|error| ErrorKind::Card(error.to_string()))?;
        let mut xz = lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::with_preset(6))
            .map_err(|error| write(&path, error))?;
        xz.write_all(&json).map_err(|error| write(&path, error))?;
        let bytes = xz.finish().map_err(|error| write(&path, error))?;
        write_kept(card, TEXTS, &bytes, fat)
    }
}

/// Writes `name` in the card's [`FOLDER`], through a temporary file renamed
/// over the old. On `fat`, without macOS's `._` files.
fn write_kept(card: &Path, name: &str, bytes: &[u8], fat: bool) -> Result<()> {
    let folder = card.join(FOLDER);
    let drop = |path: &Path| match fat {
        true => sys::drop_apple_double(path).map_err(|error| write(path, error)),
        false => Ok(()),
    };
    if !folder.is_dir() {
        fs::create_dir(&folder).map_err(|error| write(&folder, error))?;
        drop(&folder)?;
    }
    let path = folder.join(name);
    let mut file = tempfile::Builder::new()
        .prefix(".parmentier-")
        .tempfile_in(&folder)
        .map_err(|error| write(&folder, error))?;
    file.write_all(bytes).map_err(|error| write(&path, error))?;
    file.as_file()
        .sync_all()
        .map_err(|error| write(&path, error))?;
    file.persist(&path)
        .map_err(|error| write(&path, error.error))?;
    drop(&path)?;
    sys::sync_dir(&folder).map_err(|error| write(&folder, error))
}

/// `bytes` as text a merge takes: UTF-8 without NUL, up to [`TEXT_LIMIT`].
fn text(bytes: Vec<u8>) -> Option<String> {
    (u64::try_from(bytes.len()).is_ok_and(|size| size <= TEXT_LIMIT) && !bytes.contains(&0))
        .then(|| String::from_utf8(bytes).ok())
        .flatten()
}

/// The time a file was last changed, in nanoseconds since 1970.
fn modified(metadata: &fs::Metadata) -> Option<u64> {
    let since = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    u64::try_from(since.as_nanos()).ok()
}

impl Comparison {
    /// Each file of the tree or of the manifest, sorted by path.
    /// The card's files and empty folders that neither the tree, the manifest
    /// nor `ignore` know, in the card's order of names.
    fn walk(&self, ignore: &[CardGlob]) -> Result<Vec<Untracked>> {
        let fold = self.profile.is_fat();
        let mut globs = globset::GlobSetBuilder::new();
        for glob in ignore {
            // Checked when read, so it compiles.
            if let Some(glob) = card_glob(glob, fold) {
                globs.add(glob);
            }
        }
        let globs = globs
            .build()
            .map_err(|error| ErrorKind::Card(format!("ignore: {error}")))?;
        let known: BTreeSet<String> = self
            .files
            .iter()
            .map(|file| self.profile.fold(&file.path))
            .collect();
        let folders: BTreeSet<String> = self
            .tree
            .folders()
            .map(|folder| self.profile.fold(&folder.path))
            .collect();
        let mut found = Vec::new();
        let walk = Walk {
            profile: self.profile,
            globs: &globs,
            known: &known,
            folders: &folders,
        };
        walk.folder(&self.card, "", &mut found)?;
        Ok(found)
    }

    fn states(&self, readers: &mut Readers, verify: bool) -> Result<Vec<FileState>> {
        let profile = self.profile;
        let reserved = TreePath::parse(FOLDER).map_err(ErrorKind::Card)?;
        for folder in self.tree.folders() {
            if profile.fold(&folder.path.prefix(1)) == profile.fold(&reserved) {
                return Err(ErrorKind::Card(format!(
                    "{} is where parmentier keeps the card's manifest: the tree cannot use it",
                    folder.path
                ))
                .into());
            }
            let on_card = folder.path.under(&self.card);
            match fs::symlink_metadata(&on_card) {
                Ok(metadata) if !metadata.is_dir() => {
                    return Err(ErrorKind::Card(format!(
                        "{} is a file on the card, where the recipe needs a folder: move it away",
                        folder.path
                    ))
                    .into());
                }
                _ => {}
            }
        }
        let mut paths: BTreeMap<String, Paths> = BTreeMap::new();
        for node in self.tree.files() {
            if profile.fold(&node.path.prefix(1)) == profile.fold(&reserved) {
                return Err(ErrorKind::Card(format!(
                    "{} is where parmentier keeps the card's manifest: the tree cannot use it",
                    node.path
                ))
                .into());
            }
            paths.entry(profile.fold(&node.path)).or_default().tree = Some(node.path.clone());
        }
        for (path, record) in self.old.iter().flat_map(|old| &old.files) {
            let path = TreePath::parse(path).map_err(ErrorKind::Card)?;
            let key = profile.fold(&path);
            paths.entry(key).or_default().recorded = Some((path, record.clone()));
        }
        let mut states = Vec::new();
        for Paths {
            tree: tree_path,
            recorded,
        } in paths.into_values()
        {
            let wanted = match &tree_path {
                Some(path) => match self.tree.file(path) {
                    Some(node) => Some((
                        node,
                        Wanted {
                            blob: node.blob.clone(),
                            sha256: readers.sha256(&node.blob).map_err(ErrorKind::Cache)?,
                            mode: node.mode,
                        },
                    )),
                    None => None,
                },
                None => None,
            };
            let (record, path) = match (recorded, &wanted) {
                (Some((path, record)), None) => (Some(record), path),
                (recorded, Some((node, _))) => {
                    (recorded.map(|(_, record)| record), node.path.clone())
                }
                (None, None) => continue,
            };
            let owner = match (&wanted, &record) {
                (Some((node, _)), _) => node.owner.clone(),
                (None, Some(record)) => Owner {
                    part: self
                        .old
                        .as_ref()
                        .and_then(|old| old.packages.get(&record.package))
                        .and_then(|package| package.part.clone()),
                    package: record.package.clone(),
                },
                (None, None) => continue,
            };
            let wanted = wanted.map(|(_, wanted)| wanted);
            let card = self.card_file(&path, record.as_ref(), verify)?;
            let mut state = self.state(wanted.as_ref(), record.as_ref(), card.as_ref());
            let mut merged = None;
            if let (State::Conflict(Conflict::BothChanged), Some(wanted), Some(record)) =
                (state, &wanted, &record)
                && let Some(bytes) = self.merge(readers, &path, wanted, record)?
            {
                state = State::Merged;
                let sha256 = Sha256::of(&bytes);
                merged = Some((bytes, sha256));
            }
            states.push(FileState {
                path,
                owner,
                state,
                settled: None,
                wanted,
                card,
                merged,
            });
        }
        Ok(states)
    }

    /// The card's file at `path`, read unless its size and time are those
    /// the last sync recorded.
    fn card_file(
        &self,
        path: &TreePath,
        record: Option<&FileRecord>,
        verify: bool,
    ) -> Result<Option<CardFile>> {
        let on_card = path.under(&self.card);
        let metadata = match fs::symlink_metadata(&on_card) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(read(&on_card, error)),
        };
        if metadata.is_dir() {
            return Err(ErrorKind::Card(format!(
                "{path} is a folder on the card, where the recipe placed a file: move it away"
            ))
            .into());
        }
        if !metadata.is_file() {
            return Err(
                ErrorKind::Card(format!("{path} is not a regular file on the card")).into(),
            );
        }
        let size = metadata.len();
        let modified = modified(&metadata);
        if let Some(record) = record
            && !verify
            && record.size == Some(size)
            && record.modified.is_some()
            && record.modified == modified
            && let Some(sha256) = record.on_card()
        {
            return Ok(Some(CardFile {
                sha256,
                size,
                modified,
            }));
        }
        let (mut file, _) = sys::open_regular(&on_card).map_err(|error| read(&on_card, error))?;
        let mut hashed = Hashed::new(io::sink());
        io::copy(&mut file, &mut hashed).map_err(|error| read(&on_card, error))?;
        let (_, sha256, _) = hashed.finish();
        Ok(Some(CardFile {
            sha256,
            size,
            modified,
        }))
    }

    /// The card's changes to a file and the recipe's, merged line by line,
    /// with the recipe's file the last sync placed as the ancestor: none when
    /// a side is not text, the card kept no ancestor, or both changed the
    /// same lines.
    fn merge(
        &self,
        readers: &mut Readers,
        path: &TreePath,
        wanted: &Wanted,
        record: &FileRecord,
    ) -> Result<Option<Vec<u8>>> {
        let Some(ancestor) = self.texts.get(&record.sha256) else {
            return Ok(None);
        };
        if wanted.blob.size() > TEXT_LIMIT {
            return Ok(None);
        }
        let on_card = path.under(&self.card);
        if fs::symlink_metadata(&on_card)
            .map_err(|error| read(&on_card, error))?
            .len()
            > TEXT_LIMIT
        {
            return Ok(None);
        }
        let card = fs::read(&on_card).map_err(|error| read(&on_card, error))?;
        let recipe = readers.bytes(&wanted.blob).map_err(ErrorKind::Cache)?;
        let (Some(card), Some(recipe)) = (text(card), text(recipe)) else {
            return Ok(None);
        };
        Ok(diffy::merge(ancestor, &card, &recipe)
            .ok()
            .map(String::into_bytes))
    }

    /// What happens to a file, given the recipe's, the manifest's and the
    /// card's.
    fn state(
        &self,
        wanted: Option<&Wanted>,
        record: Option<&FileRecord>,
        card: Option<&CardFile>,
    ) -> State {
        let on_card = card.map(|card| card.sha256);
        match (wanted, record) {
            (Some(wanted), None) => match on_card {
                None => State::Added,
                Some(sha256) if sha256 == wanted.sha256 => State::Adopted,
                Some(_) => State::Conflict(Conflict::NotOwned),
            },
            (None, Some(record)) => match on_card {
                None => State::Same,
                Some(sha256) if sha256 == record.sha256 => State::Removed,
                Some(_) => State::Conflict(Conflict::DroppedChanged),
            },
            (Some(wanted), Some(record)) => {
                // Modes count on POSIX only: FAT keeps none.
                let changed = wanted.sha256 != record.sha256
                    || (!self.profile.is_fat() && wanted.mode != record.mode);
                if on_card == Some(wanted.sha256) && !changed {
                    State::Same
                } else if changed {
                    if on_card == Some(record.sha256) {
                        State::Replaced
                    } else if on_card == Some(wanted.sha256) {
                        State::Same
                    } else {
                        State::Conflict(Conflict::BothChanged)
                    }
                } else if on_card == record.on_card() {
                    State::Same
                } else if on_card.is_none() {
                    State::KeptRemoved
                } else {
                    State::KeptChanged
                }
            }
            (None, None) => State::Same,
        }
    }

    pub fn target(&self) -> &Name {
        &self.target
    }

    pub fn card(&self) -> &Path {
        &self.card
    }

    /// The identity of the build compared.
    pub fn identity(&self) -> Sha256 {
        self.identity
    }

    /// Whether the card was synced before.
    pub fn synced_before(&self) -> bool {
        self.old.is_some()
    }

    /// The lock's entries for the GitHub sources built.
    pub fn locked(&self) -> &Locked {
        &self.locked
    }

    /// The untracked files and empty folders, in the card's order of names:
    /// none unless [`Look::untracked`].
    pub fn untracked(&self) -> &[Untracked] {
        self.untracked.as_deref().unwrap_or_default()
    }

    /// The untracked files `path` names, from the card's root: the file, or
    /// those under the folder. The comparison must have looked for them.
    pub fn untracked_at(&self, path: &str) -> Result<Vec<&Untracked>> {
        if !path.starts_with('/') {
            return Err(ErrorKind::Card(format!(
                "{path} is not from the card's root: start it with /"
            ))
            .into());
        }
        let wanted = self.profile.fold_text(path.trim_end_matches('/'));
        let under = format!("{wanted}/");
        let found: Vec<&Untracked> = self
            .untracked()
            .iter()
            .filter(|untracked| {
                let folded = self.profile.fold_text(&untracked.path);
                !untracked.folder && (folded == wanted || folded.starts_with(&under))
            })
            .collect();
        if found.is_empty() {
            let known = self
                .files
                .iter()
                .any(|file| self.profile.fold(&file.path) == wanted);
            let why = if known {
                format!("{path} is the recipe's, or a sync placed it")
            } else {
                format!(
                    "no untracked file at {path}: the card does not hold it, or the target's ignore covers it"
                )
            };
            return Err(ErrorKind::Card(why).into());
        }
        Ok(found)
    }

    /// Every file of the tree or of the manifest, sorted by path.
    pub fn files(&self) -> &[FileState] {
        &self.files
    }

    /// The packages, in the order the recipe places them, then those it
    /// dropped.
    pub fn owners(&self) -> &[Owner] {
        &self.owners
    }

    /// A package's `x-version` at the last sync and now.
    pub fn versions(&self, package: &Name) -> (Option<&str>, Option<&str>) {
        self.versions
            .get(package)
            .map_or((None, None), |(old, new)| (old.as_deref(), new.as_deref()))
    }

    /// The recipe's bytes of a file, for `--content`.
    pub fn recipe_bytes(&mut self, file: &FileState) -> Result<Option<Vec<u8>>> {
        match &file.wanted {
            Some(wanted) => Ok(Some(
                self.readers.bytes(&wanted.blob).map_err(ErrorKind::Cache)?,
            )),
            None => Ok(None),
        }
    }

    /// Where a file is on the card.
    pub fn card_path(&self, file: &FileState) -> PathBuf {
        file.path.under(&self.card)
    }

    /// Settles every conflict for the recipe, and takes back the tree's files
    /// the card holds otherwise, even those kept for it before: each file of
    /// the tree then ends as the recipe's, and each the recipe dropped goes.
    pub fn force(&mut self) {
        for file in &mut self.files {
            let differs = match &file.wanted {
                Some(wanted) => file.card.as_ref().map(|card| card.sha256) != Some(wanted.sha256),
                None => false,
            };
            if differs || matches!(file.state, State::Conflict(_)) {
                file.settled = Some(Side::Recipe);
            }
        }
    }

    /// Settles the conflicts `take` names: all, or the conflict or merge at a
    /// path. A path that is neither is an error.
    pub fn settle(&mut self, take: &Take) -> Result<()> {
        match take {
            Take::All(side) => {
                for file in &mut self.files {
                    if matches!(file.state, State::Conflict(_)) {
                        file.settled = Some(*side);
                    }
                }
                Ok(())
            }
            Take::Path(side, path) => {
                let key = self.profile.fold(path);
                let file = self
                    .files
                    .iter_mut()
                    .find(|file| self.profile.fold(&file.path) == key)
                    .ok_or_else(|| {
                        ErrorKind::Card(format!("{path} is not a file of the card's tree"))
                    })?;
                if !matches!(file.state, State::Conflict(_) | State::Merged) {
                    return Err(ErrorKind::Card(format!("{path} is no conflict")).into());
                }
                file.settled = Some(*side);
                Ok(())
            }
        }
    }

    /// What a sync does, or would.
    pub fn totals(&self) -> Totals {
        let mut totals = Totals::default();
        for file in &self.files {
            match file.change() {
                None => {}
                Some(Change::Adopted) => totals.adopted += 1,
                Some(Change::Added) => totals.added += 1,
                Some(Change::Replaced) => totals.replaced += 1,
                Some(Change::Removed) => totals.removed += 1,
                Some(Change::Merged) => totals.merged += 1,
                Some(Change::Kept) => totals.kept += 1,
                Some(Change::Conflict) => totals.conflicts += 1,
            }
        }
        totals.untracked = self.untracked().len();
        totals
    }

    /// Makes the card hold the tree, then writes the manifest. A conflict
    /// not settled is left as the card has it: the manifest records the
    /// card's version as kept, and a file the recipe dropped as no longer
    /// its. With `prune`, also removes the untracked files and folders, and
    /// the folders they leave empty: the comparison must have looked for
    /// them.
    pub fn sync(mut self, observer: &dyn Observer, prune: bool) -> Result<Totals> {
        let totals = self.totals();
        // Folders first, parents before their contents.
        for folder in self.tree.folders() {
            let on_card = folder.path.under(&self.card);
            match fs::create_dir(&on_card) {
                Ok(()) => self.drop_apple_double(&on_card)?,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(write(&on_card, error)),
            }
        }
        let mut records = BTreeMap::new();
        let files = std::mem::take(&mut self.files);
        let writes = totals.added + totals.replaced + totals.removed + totals.merged;
        if writes > 0 {
            observer.progress(&format!(
                "writing {} to {}",
                plural(writes, "change"),
                self.card.display()
            ));
        }
        let mut removals = Vec::new();
        let mut texts = Texts {
            parmentier: VERSION,
            texts: BTreeMap::new(),
        };
        for file in files {
            let card = match (file.change(), &file.wanted, &file.merged) {
                (Some(Change::Merged), Some(wanted), Some((bytes, sha256))) => Some(write_file(
                    &self.card,
                    self.profile,
                    &file.path,
                    (wanted.mode, *sha256),
                    |out| out.write_all(bytes).map_err(|error| error.to_string()),
                )?),
                (Some(Change::Added | Change::Replaced), Some(wanted), _) => {
                    let readers = &mut self.readers;
                    Some(write_file(
                        &self.card,
                        self.profile,
                        &file.path,
                        (wanted.mode, wanted.sha256),
                        |out| readers.copy(&wanted.blob, out).map(|_| ()),
                    )?)
                }
                (Some(Change::Removed), _, _) => {
                    removals.push(file.path.clone());
                    None
                }
                _ => file.card,
            };
            let Some(wanted) = &file.wanted else {
                continue;
            };
            self.keep_text(&mut texts, wanted)?;
            let kept = match card.map(|card| card.sha256) {
                Some(sha256) if sha256 == wanted.sha256 => None,
                Some(sha256) => Some(Kept::Changed(sha256)),
                None => Some(Kept::Removed),
            };
            records.insert(
                file.path.to_string(),
                FileRecord {
                    package: file.owner.package.clone(),
                    sha256: wanted.sha256,
                    mode: wanted.mode,
                    size: card.map(|card| card.size),
                    modified: card.and_then(|card| card.modified),
                    kept,
                },
            );
        }
        for path in &removals {
            let on_card = path.under(&self.card);
            match fs::remove_file(&on_card) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(write(&on_card, error)),
            }
        }
        let kept_folders: BTreeSet<String> = self
            .tree
            .folders()
            .map(|folder| self.profile.fold(&folder.path))
            .collect();
        if prune {
            self.prune(observer, &kept_folders)?;
        }
        // The folders the recipe dropped go too, once empty, deepest first.
        let dropped: Vec<TreePath> = self
            .old
            .iter()
            .flat_map(|old| old.folders.keys())
            .filter_map(|path| TreePath::parse(path).ok())
            .filter(|path| !kept_folders.contains(&self.profile.fold(path)))
            .collect();
        for path in dropped.iter().rev() {
            // A folder holding anything else, even the user's, stays.
            let _ = fs::remove_dir(path.under(&self.card));
        }
        let manifest = Manifest {
            parmentier: VERSION,
            target: self.target.clone(),
            identity: self.identity,
            packages: self.packages.clone(),
            folders: self
                .tree
                .folders()
                .map(|folder| (folder.path.to_string(), folder.owner.package.clone()))
                .collect(),
            files: records,
        };
        if texts.texts.keys().ne(self.texts.keys()) {
            texts.write(&self.card, self.profile.is_fat())?;
        }
        manifest.write(&self.card, self.profile.is_fat())?;
        Ok(totals)
    }

    /// Keeps the recipe's file in `texts` when it is text, as the ancestor of
    /// a later merge.
    fn keep_text(&mut self, texts: &mut Texts, wanted: &Wanted) -> Result<()> {
        if let Some(kept) = self.texts.get(&wanted.sha256) {
            texts.texts.insert(wanted.sha256, kept.clone());
        } else if wanted.blob.size() <= TEXT_LIMIT
            && let Some(text) = text(self.readers.bytes(&wanted.blob).map_err(ErrorKind::Cache)?)
        {
            texts.texts.insert(wanted.sha256, text);
        }
        Ok(())
    }

    /// Removes the untracked files and folders, then the folders they leave
    /// empty, deepest first, but for the tree's.
    fn prune(&mut self, observer: &dyn Observer, kept_folders: &BTreeSet<String>) -> Result<()> {
        let Some(untracked) = self.untracked.take() else {
            return Err(ErrorKind::Card(
                "pruning needs a comparison that looked for untracked files".into(),
            )
            .into());
        };
        if !untracked.is_empty() {
            observer.progress(&format!(
                "removing {} from {}",
                plural(untracked.len(), "untracked file"),
                self.card.display()
            ));
        }
        let mut emptied = BTreeSet::new();
        for entry in &untracked {
            if entry.folder {
                emptied.insert(entry.on_card.clone());
            } else {
                match fs::remove_file(&entry.on_card) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(write(&entry.on_card, error)),
                }
            }
            let mut parent = entry.on_card.parent();
            while let Some(folder) = parent.filter(|folder| *folder != self.card) {
                emptied.insert(folder.to_owned());
                parent = folder.parent();
            }
        }
        // A folder sorts before what it holds: reversed, the deepest come first.
        for folder in emptied.iter().rev() {
            let path = folder
                .strip_prefix(&self.card)
                .map(|inside| format!("/{}", inside.to_string_lossy()))
                .unwrap_or_default();
            if kept_folders.contains(&self.profile.fold_text(&path)) {
                continue;
            }
            // A folder still holding anything stays.
            let _ = fs::remove_dir(folder);
        }
        Ok(())
    }

    /// Removes the `._` file macOS writes beside what a sync wrote, on FAT
    /// and exFAT.
    fn drop_apple_double(&self, path: &Path) -> Result<()> {
        if self.profile.is_fat() {
            sys::drop_apple_double(path).map_err(|error| write(path, error))?;
        }
        Ok(())
    }
}

/// Writes a file over the card's at `path`, through a temporary file in its
/// folder, filled by `fill`, with `mode` and `sha256`, and gives what the card
/// then holds.
fn write_file(
    card: &Path,
    profile: Profile,
    path: &TreePath,
    (mode, sha256): (u32, Sha256),
    fill: impl FnOnce(&mut dyn Write) -> std::result::Result<(), String>,
) -> Result<CardFile> {
    let on_card = path.under(card);
    let folder = on_card.parent().unwrap_or(card).to_owned();
    let mut file = tempfile::Builder::new()
        .prefix(".parmentier-")
        .tempfile_in(&folder)
        .map_err(|error| write(&folder, error))?;
    {
        let mut writer = io::BufWriter::new(file.as_file_mut());
        fill(&mut writer).map_err(|reason| ErrorKind::Cache(format!("{path}: {reason}")))?;
        writer.flush().map_err(|error| write(&on_card, error))?;
    }
    file.as_file()
        .sync_all()
        .map_err(|error| write(&on_card, error))?;
    if !profile.is_fat() {
        sys::set_mode(file.path(), mode).map_err(|error| write(&on_card, error))?;
    }
    file.persist(&on_card)
        .map_err(|error| write(&on_card, error.error))?;
    if profile.is_fat() {
        sys::drop_apple_double(&on_card).map_err(|error| write(&on_card, error))?;
    }
    let metadata = fs::metadata(&on_card).map_err(|error| read(&on_card, error))?;
    Ok(CardFile {
        sha256,
        size: metadata.len(),
        modified: modified(&metadata),
    })
}

/// What a walk of the card for untracked files knows.
struct Walk<'a> {
    profile: Profile,
    globs: &'a globset::GlobSet,
    /// The tree's and the manifest's files, folded.
    known: &'a BTreeSet<String>,
    /// The tree's folders, folded.
    folders: &'a BTreeSet<String>,
}

impl Walk<'_> {
    /// Walks the folder `on_card`, which the card spells `path` (empty for
    /// the root), into `found`. Gives whether the folder holds anything.
    fn folder(&self, on_card: &Path, path: &str, found: &mut Vec<Untracked>) -> Result<bool> {
        let unreadable = |error: io::Error| {
            let shown = if path.is_empty() { "/" } else { path };
            ErrorKind::Card(format!(
                "cannot read {shown} on the card: {error}. If the device keeps it to itself, add it to the target's ignore"
            ))
        };
        let mut entries = fs::read_dir(on_card)
            .map_err(unreadable)?
            .collect::<io::Result<Vec<_>>>()
            .map_err(unreadable)?;
        entries.sort_by_key(fs::DirEntry::file_name);
        let holds = !entries.is_empty();
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let child = format!("{path}/{name}");
            let folded = self.profile.fold_text(&child);
            if path.is_empty() && folded == self.profile.fold_text(&format!("/{FOLDER}")) {
                continue;
            }
            if self.globs.is_match(&child) {
                continue;
            }
            let kind = entry.file_type().map_err(unreadable)?;
            if kind.is_dir() {
                let inside = entry.path();
                if !self.folder(&inside, &child, found)? && !self.folders.contains(&folded) {
                    found.push(Untracked {
                        path: format!("{child}/"),
                        folder: true,
                        on_card: inside,
                    });
                }
            } else if !self.known.contains(&folded) {
                found.push(Untracked {
                    path: child,
                    folder: false,
                    on_card: entry.path(),
                });
            }
        }
        Ok(holds)
    }
}

/// "1 conflict", "2 conflicts".
fn plural(count: usize, what: &str) -> String {
    match count {
        1 => format!("1 {what}"),
        _ => format!("{count} {what}s"),
    }
}
