// SPDX-License-Identifier: 0BSD
//! The place phase: each package's sources, in recipe order, into the tree.
use std::collections::BTreeMap;

use crate::{
    archive::{self, FILE_MODE, Listing},
    blob::{Blob, Readers},
    cache::Cache,
    error::{ErrorKind, Result},
    hooks::Hooks,
    plan::{DerivedPlan, JobKey, Op, Placement, TargetPlan},
    recipe::{Limits, op::Extracted, path::TreePath},
    tree::{Node, Owner, Tree},
};

/// Lists archives once each, however many packages read them.
pub(crate) struct Archives<'a> {
    cache: &'a Cache,
    limits: &'a Limits,
    blobs: &'a BTreeMap<JobKey, Blob>,
    listings: BTreeMap<JobKey, Listing>,
}

impl<'a> Archives<'a> {
    pub(crate) fn new(
        cache: &'a Cache,
        limits: &'a Limits,
        blobs: &'a BTreeMap<JobKey, Blob>,
    ) -> Self {
        Self {
            cache,
            limits,
            blobs,
            listings: BTreeMap::new(),
        }
    }

    fn blob(&self, job: &JobKey) -> Result<&'a Blob> {
        self.blobs
            .get(job)
            .ok_or_else(|| ErrorKind::Cache("a source was not fetched".into()).into())
    }

    fn listing(&mut self, job: &JobKey) -> Result<&Listing> {
        if !self.listings.contains_key(job) {
            let blob = self.blob(job)?;
            // A github_tree's blob is the manifest of its files, never an archive.
            let listing = match job {
                JobKey::GithubTree(tree) => archive::manifest_listing(blob, self.cache)
                    .ok_or_else(|| ErrorKind::Cache(format!("the cache lost files of {tree}")))?,
                JobKey::Folder(root) => {
                    crate::folder::listing(blob, root).map_err(ErrorKind::Cache)?
                }
                _ => archive::list(blob, self.cache, self.limits).map_err(ErrorKind::Archive)?,
            };
            self.listings.insert(job.clone(), listing);
        }
        self.listings
            .get(job)
            .ok_or_else(|| ErrorKind::Cache("an archive was not listed".into()).into())
    }
}

/// Places every package of `target` into a new tree.
pub(crate) fn place(
    target: &TargetPlan,
    archives: &mut Archives<'_>,
    readers: &mut Readers,
    hooks: &Hooks<'_>,
) -> Result<Tree> {
    let mut tree = Tree::new(target.profile);
    for package in &target.packages {
        let owner = package.owner();
        for placement in &package.placements {
            let mut placer = Placer {
                tree: &mut tree,
                owner: &owner,
                policy: package.collisions,
                readers,
                hooks,
            };
            placer
                .placement(placement, archives)
                .map_err(|error| error.at(&placement.at))?;
        }
        for derived in &package.derived {
            let mut placer = Placer {
                tree: &mut tree,
                owner: &owner,
                policy: package.collisions,
                readers,
                hooks,
            };
            placer
                .derived(derived, archives)
                .map_err(|error| error.at(&derived.at))?;
        }
    }
    Ok(tree)
}

struct Placer<'a> {
    tree: &'a mut Tree,
    owner: &'a Owner,
    policy: crate::recipe::Collisions,
    readers: &'a mut Readers,
    hooks: &'a Hooks<'a>,
}

impl Placer<'_> {
    fn file(&mut self, path: TreePath, blob: Blob, mode: u32) -> Result<()> {
        let node = Node {
            path,
            blob,
            mode,
            owner: self.owner.clone(),
        };
        self.tree
            .add_file(node, self.policy, self.readers)
            .map_err(|reason| ErrorKind::Collision(reason).into())
    }

    fn folder(&mut self, path: &TreePath) -> Result<()> {
        self.tree
            .add_folder(path, self.owner)
            .map_err(|reason| ErrorKind::Collision(reason).into())
    }

    /// Reads the inputs whole, derives the files, and places them.
    fn derived(&mut self, derived: &DerivedPlan, archives: &mut Archives<'_>) -> Result<()> {
        let mut inputs = Vec::new();
        for input in &derived.inputs {
            let blob = match &input.member {
                None => archives.blob(&input.job)?.clone(),
                Some(member) => archives
                    .listing(&input.job)?
                    .member(member)
                    .map_err(ErrorKind::Archive)?
                    .blob
                    .clone(),
            };
            let blob = match &input.transform {
                Some(hook) => self
                    .hooks
                    .transform(hook, &blob, self.readers, &derived.at)?,
                None => blob,
            };
            inputs.push(self.readers.bytes(&blob).map_err(ErrorKind::Cache)?);
        }
        let made = derived.derive.derive(&inputs).map_err(ErrorKind::Place)?;
        for folder in &made.folders {
            self.folder(folder)?;
        }
        for (path, bytes) in made.files {
            let blob = archives.cache.store_bytes(&bytes, None)?;
            self.file(TreePath::clone(&path), blob, FILE_MODE)?;
        }
        Ok(())
    }

    fn placement(&mut self, placement: &Placement, archives: &mut Archives<'_>) -> Result<()> {
        if let Op::To(path) = &placement.op {
            let (blob, mode) = match &placement.member {
                None => (archives.blob(&placement.job)?.clone(), FILE_MODE),
                Some(member) => {
                    let found = archives
                        .listing(&placement.job)?
                        .member(member)
                        .map_err(ErrorKind::Archive)?;
                    (found.blob.clone(), found.mode)
                }
            };
            let blob = match &placement.transform {
                Some(hook) => self
                    .hooks
                    .transform(hook, &blob, self.readers, &placement.at)?,
                None => blob,
            };
            return self.file(TreePath::clone(path), blob, mode);
        }
        let mut listing = archives.listing(&placement.job)?.clone();
        if let Some(hook) = &placement.transform {
            listing = self.hooks.filter(hook, listing, &placement.at)?;
        }
        match &placement.op {
            Op::To(_) => Ok(()),
            Op::Place(place) => {
                let placed = place.place(&listing).map_err(ErrorKind::Place)?;
                for folder in &placed.folders {
                    self.folder(folder)?;
                }
                for member in placed.files {
                    self.file(member.path, member.blob, member.mode)?;
                }
                Ok(())
            }
            Op::Unpack(dir) => {
                self.folder(dir)?;
                for folder in &listing.folders {
                    self.folder(&dir.join(folder))?;
                }
                for member in listing.files {
                    self.file(dir.join(&member.path), member.blob, member.mode)?;
                }
                Ok(())
            }
            Op::Extract(extract) => {
                let mut used = vec![false; extract.len()];
                for folder in &listing.folders {
                    if let Extracted::Placed { path, .. } =
                        extract.place(folder).map_err(ErrorKind::Archive)?
                    {
                        self.folder(&path)?;
                    }
                }
                for member in listing.files {
                    if let Extracted::Placed { index, path } =
                        extract.place(&member.path).map_err(ErrorKind::Archive)?
                    {
                        used[index] = true;
                        self.file(path, member.blob, member.mode)?;
                    }
                }
                if let Some(index) = used.iter().position(|used| !used) {
                    return Err(ErrorKind::Archive(format!(
                        "{:?} matches no file of the archive",
                        extract.glob(index)
                    ))
                    .into());
                }
                Ok(())
            }
            Op::Folder(folder) => {
                let matching: Vec<TreePath> = listing
                    .all_folders()
                    .into_iter()
                    .filter(|candidate| folder.from.is_match(candidate))
                    .collect();
                let from = match matching.as_slice() {
                    [one] => one.clone(),
                    [] => {
                        return Err(ErrorKind::Archive(format!(
                            "{:?} matches no folder of the archive",
                            folder.from.as_str()
                        ))
                        .into());
                    }
                    [first, second, ..] => {
                        return Err(ErrorKind::Archive(format!(
                            "{:?} matches several folders of the archive, such as {first} and {second}. It must match one",
                            folder.from.as_str()
                        ))
                        .into());
                    }
                };
                self.folder(&folder.to)?;
                for inner in &listing.folders {
                    if let Some(rest) = inner.strip(&from).filter(|rest| !rest.is_root()) {
                        self.folder(&folder.to.join(&rest))?;
                    }
                }
                for member in listing.files {
                    if let Some(rest) = member.path.strip(&from) {
                        self.file(folder.to.join(&rest), member.blob, member.mode)?;
                    }
                }
                Ok(())
            }
        }
    }
}
