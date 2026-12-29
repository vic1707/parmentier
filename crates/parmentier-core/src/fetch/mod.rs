// SPDX-License-Identifier: 0BSD
//! The fetch phase: every job of the plan becomes a verified blob.
mod drive;
pub mod github;
pub mod http;
pub mod progress;

use std::{
    collections::BTreeMap,
    io,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use lzma_rust2::XzReader;
use url::Url;

use self::{
    github::{BlobCheck, GitBlob},
    http::{Http, Transport},
    progress::{Progress, Tracker},
};
use crate::{
    Observer, archive,
    blob::Blob,
    cache::Cache,
    error::{ErrorKind, Result, read},
    hash::{Hashed, Sha256},
    lock::{Locked, LockedAsset, LockedFile, LockedTree, LockedTreeFile},
    plan::{FetchJob, JobKey, Plan},
    recipe::{
        Limits,
        source::{GithubAsset, GithubFile, GithubTree, HttpsUrl},
    },
    sys,
};

/// How many downloads run at once.
const WORKERS: usize = 4;

/// How often the observer hears of the downloads under way.
const REPORT_EVERY: Duration = Duration::from_secs(1);

/// Where fetching may go.
pub enum Network<'a> {
    /// Nowhere: everything must be in the cache.
    Offline,
    Online(&'a Transport),
}

/// How a build uses a recipe's lock.
#[derive(Clone, Copy)]
pub struct Lock<'a> {
    pub locked: &'a Locked,
    /// Whether a source the lock lacks, or pins differently from the recipe,
    /// stops the build (`--locked`), rather than being resolved again.
    pub frozen: bool,
}

/// What a recipe's GitHub sources resolved to, for the lock.
enum Entry {
    Asset(GithubAsset, LockedAsset),
    File(GithubFile, LockedFile),
    Tree(GithubTree, LockedTree),
}

/// Fetches every job of the plan, a few at a time, and gives the lock's
/// entries for its GitHub sources: those the lock had, and those resolved.
/// The failure the recipe names first is reported.
pub fn fetch(
    plan: &Plan,
    cache: &Cache,
    network: &Network<'_>,
    observer: &dyn Observer,
    lock: Option<Lock<'_>>,
) -> Result<(BTreeMap<JobKey, Blob>, Locked)> {
    let http = match network {
        Network::Offline => None,
        Network::Online(transport) if needs_network(plan, cache, lock) => Some(
            Http::new((*transport).clone()).map_err(|reason| ErrorKind::Download {
                url: "https://".into(),
                reason,
            })?,
        ),
        Network::Online(_) => None,
    };
    let mut jobs: Vec<(&JobKey, &FetchJob)> = plan.jobs.iter().collect();
    jobs.sort_by_key(|(_, job)| job.order);
    let next = AtomicUsize::new(0);
    type Fetched = Result<(Blob, Option<Entry>)>;
    let results: Mutex<Vec<Option<Fetched>>> = Mutex::new(jobs.iter().map(|_| None).collect());
    let offline = matches!(network, Network::Offline);
    let tracker = Tracker::default();
    std::thread::scope(|scope| {
        scope.spawn(|| tracker.report(observer, REPORT_EVERY));
        let workers: Vec<_> = (0..WORKERS.min(jobs.len()))
            .map(|_| {
                scope.spawn(|| {
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some((key, job)) = jobs.get(index) else {
                            break;
                        };
                        let fetcher = Fetcher {
                            cache,
                            http: http.as_ref(),
                            offline,
                            limits: &plan.limits,
                            observer,
                            lock,
                            tracker: &tracker,
                            job: index,
                            place: job.at.place(),
                        };
                        let result = fetcher.run(key).map_err(|error| error.at(&job.at));
                        if let Ok(mut results) = results.lock() {
                            results[index] = Some(result);
                        }
                    }
                })
            })
            .collect();
        for worker in workers {
            // A worker that panicked leaves its result empty, reported below.
            let _ = worker.join();
        }
        tracker.stop();
    });
    let results = results
        .into_inner()
        .map_err(|_| ErrorKind::Cache("a download thread failed".into()))?;
    let mut blobs = BTreeMap::new();
    let mut locked = Locked::default();
    for ((key, _), result) in jobs.into_iter().zip(results) {
        let (blob, entry) =
            result.ok_or_else(|| ErrorKind::Cache("a download did not run".into()))??;
        blobs.insert(key.clone(), blob);
        match entry {
            Some(Entry::Asset(asset, entry)) => {
                locked.assets.insert(asset, entry);
            }
            Some(Entry::File(file, entry)) => {
                locked.files.insert(file, entry);
            }
            Some(Entry::Tree(tree, entry)) => {
                locked.trees.insert(tree, entry);
            }
            None => {}
        }
    }
    Ok((blobs, locked))
}

/// Whether some job cannot be served from the lock and the cache alone. With
/// a lock that may grow, a GitHub source it lacks is resolved online.
fn needs_network(plan: &Plan, cache: &Cache, lock: Option<Lock<'_>>) -> bool {
    let growing = lock.filter(|lock| !lock.frozen).map(|lock| lock.locked);
    let locked = lock.map(|lock| lock.locked);
    plan.jobs.keys().any(|key| match key {
        JobKey::Url(_, sha256) | JobKey::GoogleDrive(_, sha256) => cache.blob(*sha256).is_none(),
        JobKey::Github(asset, sha256) => match locked.and_then(|locked| locked.assets.get(asset)) {
            Some(entry) => cache.blob(entry.sha256).is_none(),
            None if growing.is_some() => true,
            None => sha256.is_none_or(|sha256| cache.blob(sha256).is_none()),
        },
        JobKey::GithubFile(file, _) => match locked.and_then(|locked| locked.files.get(file)) {
            Some(entry) => cache.blob(entry.sha256).is_none(),
            None if growing.is_some() => true,
            None => checked_blob(cache, file).is_none(),
        },
        JobKey::GithubTree(tree) => match locked.and_then(|locked| locked.trees.get(tree)) {
            Some(entry) => entry
                .files
                .iter()
                .any(|file| cache.blob(file.sha256).is_none()),
            None if growing.is_some() => true,
            None => checked_tree(cache, tree).is_none(),
        },
        JobKey::Path(..) | JobKey::Folder(_) | JobKey::Bytes(_) | JobKey::Xz(_) => false,
    })
}

/// The blob a github_file check approved before, if the cache still holds it.
fn checked_blob(cache: &Cache, file: &GithubFile) -> Option<Blob> {
    let sha256: Sha256 = cache.record(&github::checked_record(file))?;
    cache.blob(sha256)
}

/// The manifest of the files a github_tree check approved before, if the
/// cache still holds it and every file it names.
fn checked_tree(cache: &Cache, tree: &GithubTree) -> Option<Blob> {
    let sha256: Sha256 = cache.record(&github::tree_checked_record(tree))?;
    let blob = cache.blob(sha256)?;
    archive::manifest_listing(&blob, cache).map(|_| blob)
}

struct Fetcher<'a> {
    cache: &'a Cache,
    http: Option<&'a Http>,
    offline: bool,
    limits: &'a Limits,
    observer: &'a dyn Observer,
    lock: Option<Lock<'a>>,
    tracker: &'a Tracker,
    /// The job's index, which names its download.
    job: usize,
    /// Where the recipe first names the job.
    place: String,
}

const NEEDS_SHA256: &str = "the release states no SHA-256 for the asset: give its sha256";

impl<'a> Fetcher<'a> {
    fn run(&self, key: &JobKey) -> Result<(Blob, Option<Entry>)> {
        match key {
            JobKey::Github(asset, sha256) => self.github(asset, *sha256),
            JobKey::GithubFile(file, sha256) => self.github_file(file, *sha256),
            JobKey::GithubTree(tree) => self.github_tree(tree),
            _ => Ok((self.pinned(key)?, None)),
        }
    }

    /// The lock's entry for a source, unless the lock lacks it or pins
    /// another SHA-256 than the recipe: then a frozen lock stops the build.
    fn locked<T>(
        &self,
        entries: impl FnOnce(&'a Locked) -> Option<&'a T>,
        agrees: impl FnOnce(&T) -> bool,
        source: &dyn std::fmt::Display,
    ) -> Result<Option<&'a T>> {
        let Some(lock) = self.lock else {
            return Ok(None);
        };
        let found = entries(lock.locked);
        match found {
            Some(entry) if agrees(entry) => Ok(Some(entry)),
            _ if lock.frozen => Err(ErrorKind::Lock(format!(
                "{source} {}: run parm lock",
                if found.is_some() {
                    "has another SHA-256 in the lock than in the recipe"
                } else {
                    "is not in the lock"
                }
            ))
            .into()),
            _ => Ok(None),
        }
    }

    /// A source the recipe pins itself.
    fn pinned(&self, key: &JobKey) -> Result<Blob> {
        match key {
            JobKey::Path(path, sha256) => {
                let (mut file, _) = sys::open_regular(path).map_err(|error| read(path, error))?;
                let mut hashed = Hashed::new(io::sink());
                io::copy(&mut file, &mut hashed).map_err(|error| read(path, error))?;
                let (_, actual, size) = hashed.finish();
                check(*sha256, actual)?;
                Ok(Blob::File {
                    path: path.to_owned(),
                    size,
                    sha256: actual,
                })
            }
            JobKey::Folder(root) => crate::folder::fetch(root, self.cache),
            JobKey::Bytes(bytes) => self.cache.store_bytes(bytes, None),
            JobKey::Xz(compressed) => {
                let mut pending = self.cache.pending()?;
                let mut reader = XzReader::new(&compressed[..], true);
                pending
                    .fill(&mut reader, *self.limits.archive_member)
                    .map_err(|error| {
                        crate::error::recipe(format!(
                            "cannot decompress the inline_xz file: {error}"
                        ))
                    })?;
                self.cache.store(pending, None)
            }
            JobKey::Url(url, sha256) => {
                if let Some(blob) = self.cache.blob(*sha256) {
                    return Ok(blob);
                }
                let http = self.online(&format!("{url} is not in the cache"))?;
                self.download(http, url, Some(*sha256))
            }
            JobKey::GoogleDrive(id, sha256) => {
                if let Some(blob) = self.cache.blob(*sha256) {
                    return Ok(blob);
                }
                let http = self.online(&format!("google_drive {id} is not in the cache"))?;
                let url = drive::url(http, id).map_err(|reason| ErrorKind::Download {
                    url: format!("google_drive {id}"),
                    reason,
                })?;
                let progress = self.start(&url, None);
                let mut pending = self.cache.pending()?;
                drive::download(http, &url, &mut pending, &progress).map_err(|reason| {
                    ErrorKind::Download {
                        url: url.to_string(),
                        reason,
                    }
                })?;
                self.cache.store(pending, Some(*sha256))
            }
            JobKey::Github(..) | JobKey::GithubFile(..) | JobKey::GithubTree(_) => {
                Err(ErrorKind::Cache("a GitHub source was fetched as a pinned one".into()).into())
            }
        }
    }

    fn github(&self, asset: &GithubAsset, sha256: Option<Sha256>) -> Result<(Blob, Option<Entry>)> {
        let entry = self.locked(
            |locked| locked.assets.get(asset),
            |entry| sha256.is_none_or(|sha256| sha256 == entry.sha256),
            asset,
        )?;
        if let Some(entry) = entry {
            let blob = match self.cache.blob(entry.sha256) {
                Some(blob) => blob,
                None => {
                    let http = self.online(&format!("the {asset} asset is not in the cache"))?;
                    self.download(http, &entry.url, Some(entry.sha256))?
                }
            };
            return Ok((blob, Some(Entry::Asset(asset.clone(), entry.clone()))));
        }
        // Without a lock to fill, the recipe's sha256 is enough.
        if !self.resolving()
            && let Some(blob) = sha256.and_then(|sha256| self.cache.blob(sha256))
        {
            return Ok((blob, None));
        }
        let http = self.online(&match sha256 {
            Some(_) => format!("the {asset} asset is not in the cache"),
            None => format!(
                "the {asset} asset needs a sha256 in the recipe, or the lock, to build offline"
            ),
        })?;
        let release = github::find_asset(http, asset).map_err(ErrorKind::Github)?;
        let expected = match (sha256, release.sha256) {
            (Some(recipe), Some(github)) if recipe != github => {
                return Err(ErrorKind::Github(format!(
                    "the recipe's sha256 for {} is not the one GitHub states\n  recipe {recipe}\n  GitHub {github}",
                    release.name
                ))
                .into());
            }
            (Some(sha256), _) | (None, Some(sha256)) => Some(sha256),
            // The lock pins what this download gives.
            (None, None) if self.lock.is_some() => None,
            (None, None) => return Err(ErrorKind::Github(NEEDS_SHA256.into()).into()),
        };
        let blob = match expected.and_then(|sha256| self.cache.blob(sha256)) {
            Some(blob) => blob,
            None => self.download(http, &release.url, expected)?,
        };
        let Blob::File { sha256: actual, .. } = &blob else {
            return Err(ErrorKind::Cache("a download was not stored".into()).into());
        };
        if expected.is_none() {
            self.observer.notice(&format!(
                "{}: GitHub states no SHA-256 for {}, so the lock pins the one downloaded",
                self.place, release.name
            ));
        }
        let entry = LockedAsset {
            tag: release.tag,
            name: release.name,
            url: release.url,
            sha256: *actual,
        };
        Ok((blob, Some(Entry::Asset(asset.clone(), entry))))
    }

    fn github_file(
        &self,
        file: &GithubFile,
        sha256: Option<Sha256>,
    ) -> Result<(Blob, Option<Entry>)> {
        let entry = self.locked(
            |locked| locked.files.get(file),
            |entry| sha256.is_none_or(|sha256| sha256 == entry.sha256),
            file,
        )?;
        if let Some(entry) = entry {
            let blob = match self.cache.blob(entry.sha256) {
                Some(blob) => blob,
                None => {
                    let http = self.online(&format!("{file} is not in the cache"))?;
                    let url = github::file_url(http, file).map_err(ErrorKind::Github)?;
                    self.checked_download(
                        http,
                        &url,
                        entry.blob,
                        Some(entry.sha256),
                        &self.start(&url, None),
                    )?
                }
            };
            return Ok((blob, Some(Entry::File(file.clone(), entry.clone()))));
        }
        if let Some(blob) = checked_blob(self.cache, file) {
            if let (Some(expected), Blob::File { sha256: actual, .. }) = (sha256, &blob) {
                check(Some(expected), *actual)?;
            }
            let entry = self.file_entry(&blob)?;
            return Ok((blob, entry.map(|entry| Entry::File(file.clone(), entry))));
        }
        let http = self.online(&format!(
            "{file} has not been checked against its commit in the cache"
        ))?;
        let git_blob = github::find_file(http, self.cache, file).map_err(ErrorKind::Github)?;
        let url = github::file_url(http, file).map_err(ErrorKind::Github)?;
        let blob = self.checked_download(http, &url, git_blob, sha256, &self.start(&url, None))?;
        let Blob::File { sha256: actual, .. } = &blob else {
            return Err(ErrorKind::Cache("a download was not stored".into()).into());
        };
        // A failure to record only costs a download next time.
        let _ = self.cache.set_record(&github::checked_record(file), actual);
        let entry = LockedFile {
            blob: git_blob,
            sha256: *actual,
        };
        Ok((blob, Some(Entry::File(file.clone(), entry))))
    }

    /// The lock's entry for a commit's file checked earlier, when there is a
    /// lock to fill.
    fn file_entry(&self, blob: &Blob) -> Result<Option<LockedFile>> {
        let (Some(_), Blob::File { path, sha256, .. }) = (self.lock, blob) else {
            return Ok(None);
        };
        Ok(Some(LockedFile {
            blob: GitBlob::of_file(path).map_err(|error| read(path, error))?,
            sha256: *sha256,
        }))
    }

    /// Downloads `url` into the cache, checked against the file a commit
    /// records, and against `sha256` when given.
    fn checked_download(
        &self,
        http: &Http,
        url: &HttpsUrl,
        git_blob: GitBlob,
        sha256: Option<Sha256>,
        progress: &Progress<'_>,
    ) -> Result<Blob> {
        let failed = |reason| ErrorKind::Download {
            url: url.to_string(),
            reason,
        };
        let mut checked = BlobCheck::new(self.cache.pending()?, git_blob);
        http.download(url, &mut checked, progress).map_err(failed)?;
        let pending = checked.finish().map_err(failed)?;
        self.cache.store(pending, sha256)
    }

    /// The files a github_tree's glob matches, read as an archive: from the
    /// lock, or listed from the commit, each checked against the commit.
    fn github_tree(&self, tree: &GithubTree) -> Result<(Blob, Option<Entry>)> {
        if let Some(entry) = self.locked(|locked| locked.trees.get(tree), |_| true, tree)? {
            let blob = self.locked_tree(tree, entry)?;
            return Ok((blob, Some(Entry::Tree(tree.clone(), entry.clone()))));
        }
        if let Some(blob) = checked_tree(self.cache, tree) {
            let entry = self.tree_entry(&blob)?;
            return Ok((blob, entry.map(|entry| Entry::Tree(tree.clone(), entry))));
        }
        let http = self.online(&format!(
            "{tree} has not been checked against its commit in the cache"
        ))?;
        let files = github::find_tree(http, self.cache, tree).map_err(ErrorKind::Github)?;
        let locked = LockedTree {
            files: files
                .iter()
                .map(|file| LockedTreeFile {
                    path: file.path.clone(),
                    blob: file.blob,
                    executable: file.mode & 0o111 != 0,
                    // Filled in as each file downloads.
                    sha256: Sha256([0; 32]),
                })
                .collect(),
        };
        let (blob, locked) = self.tree_files(tree, Some(http), locked, false)?;
        if let Blob::File { sha256, .. } = &blob {
            // A failure to record only costs the downloads next time.
            let _ = self
                .cache
                .set_record(&github::tree_checked_record(tree), sha256);
        }
        Ok((blob, Some(Entry::Tree(tree.clone(), locked))))
    }

    /// A tree the lock pins: its files from the cache, or downloaded.
    fn locked_tree(&self, tree: &GithubTree, entry: &LockedTree) -> Result<Blob> {
        let missing = entry
            .files
            .iter()
            .any(|file| self.cache.blob(file.sha256).is_none());
        let http = if missing {
            Some(self.online(&format!("{tree} is not in the cache"))?)
        } else {
            None
        };
        Ok(self.tree_files(tree, http, entry.clone(), true)?.0)
    }

    /// Stores the manifest of a tree's files, downloading those the cache
    /// lacks. With `pinned`, each file must have the SHA-256 the lock gives.
    fn tree_files(
        &self,
        tree: &GithubTree,
        http: Option<&Http>,
        mut locked: LockedTree,
        pinned: bool,
    ) -> Result<(Blob, LockedTree)> {
        let paths = archive::tree_paths(
            locked
                .files
                .iter()
                .map(|file| (file.path.as_str(), file.blob.size())),
            self.limits,
        )
        .map_err(ErrorKind::Github)?;
        let progress = http.map(|_| {
            let total = paths
                .iter()
                .map(|(index, _)| locked.files[*index].blob.size())
                .sum();
            self.observer.progress(&format!(
                "downloading {}: {} of {tree}",
                self.place,
                match paths.len() {
                    1 => "1 file".to_owned(),
                    count => format!("{count} files"),
                }
            ));
            self.tracker
                .start(self.job, self.place.clone(), Some(total))
        });
        let mut manifest = Vec::new();
        for (index, path) in paths {
            let file = &mut locked.files[index];
            let cached = if pinned {
                self.cache.blob(file.sha256)
            } else {
                None
            };
            let blob = match (cached, http, &progress) {
                (Some(blob), _, _) => blob,
                (None, Some(http), Some(progress)) => {
                    let url = github::raw_url(http, &tree.repo, tree.commit, &file.path)
                        .map_err(ErrorKind::Github)?;
                    let expected = pinned.then_some(file.sha256);
                    self.checked_download(http, &url, file.blob, expected, progress)?
                }
                _ => {
                    return Err(ErrorKind::Offline(format!(
                        "{tree} is not in the cache: cannot fetch it offline"
                    ))
                    .into());
                }
            };
            let Blob::File { sha256, .. } = blob else {
                return Err(ErrorKind::Cache("a download was not stored".into()).into());
            };
            file.sha256 = sha256;
            let mode = if file.executable {
                0o755
            } else {
                archive::FILE_MODE
            };
            manifest.push((path, sha256, mode));
        }
        let bytes = archive::manifest(manifest).map_err(ErrorKind::Cache)?;
        Ok((self.cache.store_bytes(&bytes, None)?, locked))
    }

    /// The lock's entry for a tree checked earlier, when there is a lock to
    /// fill: each file's blob is computed again from the cache.
    fn tree_entry(&self, blob: &Blob) -> Result<Option<LockedTree>> {
        if self.lock.is_none() {
            return Ok(None);
        }
        let listing = archive::manifest_listing(blob, self.cache)
            .ok_or_else(|| ErrorKind::Cache("a checked tree's files left the cache".into()))?;
        let files = listing
            .files
            .iter()
            .map(|member| {
                let Blob::File { path, sha256, .. } = &member.blob else {
                    return Err(ErrorKind::Cache("a tree file is not a whole file".into()).into());
                };
                Ok(LockedTreeFile {
                    path: member.path.names().join("/"),
                    blob: GitBlob::of_file(path).map_err(|error| read(path, error))?,
                    executable: member.mode & 0o111 != 0,
                    sha256: *sha256,
                })
            })
            .collect::<Result<_>>()?;
        Ok(Some(LockedTree { files }))
    }

    /// Whether this fetch fills a lock, and so resolves GitHub sources
    /// online rather than from the recipe's sha256 alone.
    fn resolving(&self) -> bool {
        self.lock.is_some_and(|lock| !lock.frozen) && self.http.is_some() && !self.offline
    }

    /// The client, or an error saying what an offline build lacks.
    fn online(&self, missing: &str) -> Result<&Http> {
        match self.http {
            Some(http) if !self.offline => Ok(http),
            _ => Err(ErrorKind::Offline(format!("{missing}: cannot fetch it offline")).into()),
        }
    }

    /// Says the download of `url` begins, and lists it until it ends.
    fn start(&self, url: &Url, size: Option<u64>) -> Progress<'_> {
        self.observer
            .progress(&format!("downloading {}: {url}", self.place));
        self.tracker.start(self.job, self.place.clone(), size)
    }

    fn download(&self, http: &Http, url: &Url, sha256: Option<Sha256>) -> Result<Blob> {
        let progress = self.start(url, None);
        let mut pending = self.cache.pending()?;
        http.download(url, &mut pending, &progress)
            .map_err(|reason| ErrorKind::Download {
                url: url.to_string(),
                reason,
            })?;
        self.cache.store(pending, sha256)
    }
}

fn check(expected: Option<Sha256>, actual: Sha256) -> Result<()> {
    match expected {
        Some(expected) if expected != actual => {
            Err(ErrorKind::Mismatch { expected, actual }.into())
        }
        _ => Ok(()),
    }
}
