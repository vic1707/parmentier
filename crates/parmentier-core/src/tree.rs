// SPDX-License-Identifier: 0BSD
//! The virtual tree: every file and folder of a target, and the package that
//! owns each. Nothing reaches disk until the tree is valid.
use std::collections::BTreeMap;

use crate::{
    archive::FOLDER_MODE,
    blob::{Blob, Readers},
    profile::Profile,
    recipe::{Collisions, Name, path::TreePath},
};

/// The package that placed a file, and the part of the target holding it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owner {
    pub part: Option<Name>,
    pub package: Name,
}

/// `mk8 › ctgp-dx`, or `hekate` outside a part.
impl std::fmt::Display for Owner {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.part {
            Some(part) => write!(formatter, "{part} › {}", self.package),
            None => write!(formatter, "{}", self.package),
        }
    }
}

/// A file of the tree.
#[derive(Clone, Debug)]
pub struct Node {
    /// The path as first written: on a profile that ignores case, a later
    /// write to the same file keeps it.
    pub path: TreePath,
    pub blob: Blob,
    pub mode: u32,
    /// The package that placed the file, or whose hook wrote it.
    pub owner: Owner,
}

/// A folder of the tree.
#[derive(Clone, Debug)]
pub struct Folder {
    pub path: TreePath,
    pub mode: u32,
    pub owner: Owner,
}

/// The files and folders of one target, keyed by path as the profile compares them.
#[derive(Debug)]
pub struct Tree {
    profile: Profile,
    files: BTreeMap<String, Node>,
    folders: BTreeMap<String, Folder>,
    notices: Vec<String>,
}

impl Tree {
    pub fn new(profile: Profile) -> Self {
        Self {
            profile,
            files: BTreeMap::new(),
            folders: BTreeMap::new(),
            notices: Vec::new(),
        }
    }

    pub fn profile(&self) -> Profile {
        self.profile
    }

    /// The files, sorted as the profile compares paths.
    pub fn files(&self) -> impl Iterator<Item = &Node> {
        self.files.values()
    }

    /// The folders, parents before their contents.
    pub fn folders(&self) -> impl Iterator<Item = &Folder> {
        self.folders.values()
    }

    /// What happened that the user should know, such as a file replaced.
    pub fn notices(&self) -> &[String] {
        &self.notices
    }

    /// `path`, with each folder named as the tree first named it.
    fn spelled(&self, path: &TreePath) -> TreePath {
        let mut spelled = TreePath::default();
        for (depth, name) in path.names().iter().enumerate() {
            spelled = match self
                .folders
                .get(&self.profile.fold(&path.prefix(depth + 1)))
            {
                Some(folder) => folder.path.clone(),
                None => spelled.child(name),
            };
        }
        spelled
    }

    /// Adds the folders holding `path`, refusing a file in the way.
    fn parents(&mut self, path: &TreePath, owner: &Owner) -> Result<(), String> {
        for parent in path.parents() {
            let key = self.profile.fold(&parent);
            if let Some(file) = self.files.get(&key) {
                return Err(format!(
                    "{path} needs {} to be a folder, but {} placed a file there",
                    file.path, file.owner
                ));
            }
            if !self.folders.contains_key(&key) {
                let spelled = self.spelled(&parent);
                self.folders.insert(
                    key,
                    Folder {
                        path: spelled,
                        mode: FOLDER_MODE,
                        owner: owner.clone(),
                    },
                );
            }
        }
        Ok(())
    }

    /// Adds a folder, which may already exist.
    pub fn add_folder(&mut self, path: &TreePath, owner: &Owner) -> Result<(), String> {
        if path.is_root() {
            return Ok(());
        }
        self.parents(path, owner)?;
        let key = self.profile.fold(path);
        if let Some(file) = self.files.get(&key) {
            return Err(format!(
                "{path} is a folder, but {} placed a file there",
                file.owner
            ));
        }
        if !self.folders.contains_key(&key) {
            let spelled = self.spelled(path);
            self.folders.insert(
                key,
                Folder {
                    path: spelled,
                    mode: FOLDER_MODE,
                    owner: owner.clone(),
                },
            );
        }
        Ok(())
    }

    /// Adds a file, settling a clash with another package's file by `policy`.
    /// Two files of one package at one path are always an error, and two
    /// parts' files are settled as `error` settles them.
    pub fn add_file(
        &mut self,
        node: Node,
        policy: Collisions,
        readers: &mut Readers,
    ) -> Result<(), String> {
        let path = node.path.clone();
        if path.is_root() {
            return Err("the root is a folder, not a file".into());
        }
        self.parents(&path, &node.owner)?;
        let key = self.profile.fold(&path);
        if self.folders.contains_key(&key) {
            return Err(format!("{path} is a file, but a folder is already there"));
        }
        let node = Node {
            path: self.spelled(&path),
            ..node
        };
        let Some(earlier) = self.files.get(&key) else {
            self.files.insert(key, node);
            return Ok(());
        };
        if earlier.owner == node.owner {
            return Err(format!("{} places two files at {path}", node.owner));
        }
        let parts = earlier.owner.part != node.owner.part;
        match if parts { Collisions::Error } else { policy } {
            Collisions::Overwrite => {
                self.notices.push(format!(
                    "{} replaces {}'s {}",
                    node.owner, earlier.owner, earlier.path
                ));
                let kept_path = earlier.path.clone();
                self.files.insert(
                    key,
                    Node {
                        path: kept_path,
                        ..node
                    },
                );
            }
            Collisions::KeepFirst => {
                self.notices.push(format!(
                    "{} keeps its {}; {}'s is left out",
                    earlier.owner, earlier.path, node.owner
                ));
            }
            Collisions::Error => {
                let same = readers.sha256(&earlier.blob)? == readers.sha256(&node.blob)?
                    && earlier.mode == node.mode;
                let fix = match parts {
                    true => "Two parts never place one path: remove one",
                    false => "Remove one, or set `collisions`",
                };
                if !same {
                    return Err(format!(
                        "{} and {} both place {path}, with different contents. {fix}",
                        earlier.owner, node.owner
                    ));
                }
            }
        }
        Ok(())
    }

    /// The file at `path`, if there is one.
    pub fn file(&self, path: &TreePath) -> Option<&Node> {
        self.files.get(&self.profile.fold(path))
    }

    /// The package that made the folder at `path`, if there is one.
    pub fn folder_owner(&self, path: &TreePath) -> Option<&Owner> {
        let folder = self.folders.get(&self.profile.fold(path))?;
        Some(&folder.owner)
    }

    /// Whether `path` is a folder of the tree. The root always is.
    pub fn is_folder(&self, path: &TreePath) -> bool {
        path.is_root() || self.folders.contains_key(&self.profile.fold(path))
    }

    /// Writes a file for a hook of `node.owner`: its own file is replaced,
    /// another package's goes through `policy`.
    pub fn write(
        &mut self,
        node: Node,
        policy: Collisions,
        readers: &mut Readers,
    ) -> Result<(), String> {
        let key = self.profile.fold(&node.path);
        match self.files.get_mut(&key) {
            Some(own) if own.owner == node.owner => {
                own.blob = node.blob;
                own.mode = node.mode;
                Ok(())
            }
            _ => self.add_file(node, policy, readers),
        }
    }

    /// Sets a file's permission bits.
    pub fn set_mode(&mut self, path: &TreePath, mode: u32) -> Result<(), String> {
        let key = self.profile.fold(path);
        let file = self
            .files
            .get_mut(&key)
            .ok_or_else(|| format!("{path} is not a file of the tree"))?;
        file.mode = mode;
        Ok(())
    }

    /// Removes a file, or a folder and everything in it, and returns what
    /// was removed: its files and its folders.
    pub fn remove(&mut self, path: &TreePath) -> Result<(Vec<Node>, Vec<TreePath>), String> {
        if path.is_root() {
            return Err("the root cannot be removed".into());
        }
        let key = self.profile.fold(path);
        if let Some(file) = self.files.remove(&key) {
            return Ok((vec![file], Vec::new()));
        }
        if !self.folders.contains_key(&key) {
            return Err(format!("{path} is not in the tree"));
        }
        let inside = |other: &String| *other == key || other.starts_with(&format!("{key}/"));
        let files = take(&mut self.files, inside).into_values().collect();
        let folders = take(&mut self.folders, inside)
            .into_values()
            .map(|folder| folder.path)
            .collect();
        Ok((files, folders))
    }

    /// Checks every path and size against the profile.
    pub fn validate(&self) -> Result<(), String> {
        for folder in self.folders.values() {
            self.profile.check(&folder.path)?;
        }
        for file in self.files.values() {
            self.profile.check(&file.path)?;
            self.profile.check_size(&file.path, file.blob.size())?;
        }
        Ok(())
    }
}

/// Takes the entries of `map` whose keys `pick` chooses.
fn take<V>(map: &mut BTreeMap<String, V>, pick: impl Fn(&String) -> bool) -> BTreeMap<String, V> {
    let (taken, kept) = std::mem::take(map)
        .into_iter()
        .partition(|(key, _)| pick(key));
    *map = kept;
    taken
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{cache::Cache, recipe::Name};

    fn name(text: &str) -> Name {
        Name::try_from(text.to_owned()).unwrap()
    }

    /// `owner` is a package, or `part/package`.
    fn owner(owner: &str) -> Owner {
        match owner.split_once('/') {
            Some((part, package)) => Owner {
                part: Some(name(part)),
                package: name(package),
            },
            None => Owner {
                part: None,
                package: name(owner),
            },
        }
    }

    fn node(cache: &Cache, path: &str, bytes: &[u8], owner_name: &str) -> Node {
        Node {
            path: TreePath::parse(path).unwrap(),
            blob: cache.store_bytes(bytes, None).unwrap(),
            mode: 0o644,
            owner: owner(owner_name),
        }
    }

    fn add(tree: &mut Tree, node: Node, policy: Collisions) -> Result<(), String> {
        tree.add_file(node, policy, &mut Readers::default())
    }

    #[test]
    fn overwrite_and_keep_first_leave_a_notice() {
        let cache = Cache::temporary().unwrap();
        let mut tree = Tree::new(Profile::Posix);
        add(
            &mut tree,
            node(&cache, "/a", b"1", "one"),
            Collisions::Overwrite,
        )
        .unwrap();
        add(
            &mut tree,
            node(&cache, "/a", b"2", "two"),
            Collisions::Overwrite,
        )
        .unwrap();
        add(
            &mut tree,
            node(&cache, "/a", b"3", "three"),
            Collisions::KeepFirst,
        )
        .unwrap();
        let file = tree.files().next().unwrap();
        assert_eq!(file.owner.to_string(), "two");
        assert_eq!(tree.notices().len(), 2);
    }

    #[test]
    fn error_allows_identical_files_only() {
        let cache = Cache::temporary().unwrap();
        let mut tree = Tree::new(Profile::Posix);
        add(
            &mut tree,
            node(&cache, "/a", b"1", "one"),
            Collisions::Error,
        )
        .unwrap();
        add(
            &mut tree,
            node(&cache, "/a", b"1", "two"),
            Collisions::Error,
        )
        .unwrap();
        let error = add(
            &mut tree,
            node(&cache, "/a", b"2", "three"),
            Collisions::Error,
        )
        .unwrap_err();
        assert!(error.contains("one and three both place /a"), "{error}");
    }

    #[test]
    fn two_parts_never_place_one_path() {
        let cache = Cache::temporary().unwrap();
        let mut tree = Tree::new(Profile::Posix);
        let mut add_as = |owner: &str, bytes: &[u8]| {
            add(
                &mut tree,
                node(&cache, "/a", bytes, owner),
                Collisions::Overwrite,
            )
        };
        add_as("mk8/ctgp", b"1").unwrap();
        add_as("smo/rando", b"1").expect("the same file is fine");
        let error = add_as("smo/other", b"2").unwrap_err();
        assert!(
            error.contains("mk8 › ctgp and smo › other both place /a")
                && error.contains("Two parts never place one path"),
            "{error}"
        );
        let error = add_as("hekate", b"2").unwrap_err();
        assert!(error.contains("mk8 › ctgp and hekate"), "{error}");
        add_as("mk8/config", b"3").expect("one part follows `collisions`");
    }

    #[test]
    fn one_package_never_places_a_path_twice() {
        let cache = Cache::temporary().unwrap();
        let mut tree = Tree::new(Profile::Posix);
        add(
            &mut tree,
            node(&cache, "/a", b"1", "one"),
            Collisions::Overwrite,
        )
        .unwrap();
        let error = add(
            &mut tree,
            node(&cache, "/a", b"2", "one"),
            Collisions::Overwrite,
        )
        .unwrap_err();
        assert!(error.contains("places two files"), "{error}");
    }

    #[test]
    fn fat_folds_case_and_keeps_the_first_spelling() {
        let cache = Cache::temporary().unwrap();
        let mut tree = Tree::new(Profile::Fat32);
        add(
            &mut tree,
            node(&cache, "/Atmosphere/a", b"1", "one"),
            Collisions::Error,
        )
        .unwrap();
        add(
            &mut tree,
            node(&cache, "/atmosphere/B", b"2", "two"),
            Collisions::Error,
        )
        .unwrap();
        let error = add(
            &mut tree,
            node(&cache, "/ATMOSPHERE/A", b"3", "three"),
            Collisions::Error,
        )
        .unwrap_err();
        assert!(error.contains("both place"), "{error}");
        let paths: Vec<String> = tree.files().map(|file| file.path.to_string()).collect();
        assert_eq!(paths, ["/Atmosphere/a", "/Atmosphere/B"]);
        let posix = Tree::new(Profile::Posix);
        assert_eq!(posix.profile(), Profile::Posix);
    }

    #[test]
    fn a_file_and_a_folder_never_share_a_path() {
        let cache = Cache::temporary().unwrap();
        let mut tree = Tree::new(Profile::Posix);
        add(
            &mut tree,
            node(&cache, "/a", b"1", "one"),
            Collisions::Overwrite,
        )
        .unwrap();
        assert!(
            add(
                &mut tree,
                node(&cache, "/a/b", b"2", "two"),
                Collisions::Overwrite
            )
            .is_err()
        );
        tree.add_folder(&TreePath::parse("/c").unwrap(), &owner("one"))
            .unwrap();
        assert!(
            add(
                &mut tree,
                node(&cache, "/c", b"2", "two"),
                Collisions::Overwrite
            )
            .is_err()
        );
    }
}
