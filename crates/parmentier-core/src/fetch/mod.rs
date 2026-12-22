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

use self::{
    github::BlobCheck,
    http::{Http, Transport},
    progress::{Progress, Tracker},
};
use crate::{
    Observer, archive,
    blob::Blob,
    cache::Cache,
    error::{ErrorKind, Result, read},
    hash::{Hashed, Sha256},
    plan::{FetchJob, JobKey, Plan},
    recipe::{
        Limits,
        source::{GithubFile, GithubTree, HttpsUrl},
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

/// Fetches every job of the plan, a few at a time. The failure the recipe
/// names first is reported.
pub fn fetch(
    plan: &Plan,
    cache: &Cache,
    network: &Network<'_>,
    observer: &dyn Observer,
) -> Result<BTreeMap<JobKey, Blob>> {
    let http = match network {
        Network::Offline => None,
        Network::Online(transport) if needs_network(plan, cache) => Some(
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
    let results: Mutex<Vec<Option<Result<Blob>>>> = Mutex::new(jobs.iter().map(|_| None).collect());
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
    for ((key, _), result) in jobs.into_iter().zip(results) {
        let blob = result.ok_or_else(|| ErrorKind::Cache("a download did not run".into()))??;
        blobs.insert(key.clone(), blob);
    }
    Ok(blobs)
}

/// Whether some job cannot be served from the cache alone.
fn needs_network(plan: &Plan, cache: &Cache) -> bool {
    plan.jobs.keys().any(|key| match key {
        JobKey::Url(_, sha256) | JobKey::GoogleDrive(_, sha256) => cache.blob(*sha256).is_none(),
        JobKey::Github(_, sha256) => sha256.is_none_or(|sha256| cache.blob(sha256).is_none()),
        JobKey::GithubFile(file, _) => checked_blob(cache, file).is_none(),
        JobKey::GithubTree(tree) => checked_tree(cache, tree).is_none(),
        JobKey::Path(..) | JobKey::Bytes(_) | JobKey::Xz(_) => false,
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
    tracker: &'a Tracker,
    /// The job's index, which names its download.
    job: usize,
    /// Where the recipe first names the job.
    place: String,
}

const NEEDS_SHA256: &str = "the release states no SHA-256 for the asset: give its sha256";

impl Fetcher<'_> {
    fn run(&self, key: &JobKey) -> Result<Blob> {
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
                self.download(http, url, *sha256)
            }
            JobKey::GithubTree(tree) => self.github_tree(tree),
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
            JobKey::Github(asset, sha256) => {
                if let Some(blob) = sha256.and_then(|sha256| self.cache.blob(sha256)) {
                    return Ok(blob);
                }
                let http = self.online(&match sha256 {
                    Some(_) => format!("the {asset} asset is not in the cache"),
                    None => {
                        format!("the {asset} asset needs a sha256 in the recipe to build offline")
                    }
                })?;
                let release = github::find_asset(http, asset).map_err(ErrorKind::Github)?;
                let expected = match (*sha256, release.sha256) {
                    (Some(recipe), Some(github)) if recipe != github => {
                        return Err(ErrorKind::Github(format!(
                            "the recipe's sha256 for {} is not the one GitHub states\n  recipe {recipe}\n  GitHub {github}",
                            release.name
                        ))
                        .into());
                    }
                    (Some(sha256), _) | (None, Some(sha256)) => sha256,
                    (None, None) => return Err(ErrorKind::Github(NEEDS_SHA256.into()).into()),
                };
                if let Some(blob) = self.cache.blob(expected) {
                    return Ok(blob);
                }
                self.download(http, &release.url, expected)
            }
            JobKey::GithubFile(file, sha256) => {
                if let Some(blob) = checked_blob(self.cache, file) {
                    if let (Some(expected), Blob::File { sha256: actual, .. }) = (sha256, &blob) {
                        check(Some(*expected), *actual)?;
                    }
                    return Ok(blob);
                }
                let http = self.online(&format!(
                    "{file} has not been checked against its commit in the cache"
                ))?;
                let git_blob =
                    github::find_file(http, self.cache, file).map_err(ErrorKind::Github)?;
                let url = github::file_url(http, file).map_err(ErrorKind::Github)?;
                let progress = self.start(&url, None);
                let mut checked = BlobCheck::new(self.cache.pending()?, git_blob);
                http.download(&url, &mut checked, &progress)
                    .map_err(|reason| ErrorKind::Download {
                        url: url.to_string(),
                        reason,
                    })?;
                let pending = checked.finish().map_err(|reason| ErrorKind::Download {
                    url: url.to_string(),
                    reason,
                })?;
                let blob = self.cache.store(pending, *sha256)?;
                if let Blob::File { sha256, .. } = &blob {
                    // A failure to record only costs a download next time.
                    let _ = self.cache.set_record(&github::checked_record(file), sha256);
                }
                Ok(blob)
            }
        }
    }

    /// Downloads every file the glob matches, each checked against the
    /// commit, and stores their manifest.
    fn github_tree(&self, tree: &GithubTree) -> Result<Blob> {
        if let Some(blob) = checked_tree(self.cache, tree) {
            return Ok(blob);
        }
        let http = self.online(&format!(
            "{tree} has not been checked against its commit in the cache"
        ))?;
        let files = github::find_tree(http, self.cache, tree).map_err(ErrorKind::Github)?;
        let paths = archive::tree_paths(
            files
                .iter()
                .map(|file| (file.path.as_str(), file.blob.size())),
            self.limits,
        )
        .map_err(ErrorKind::Github)?;
        let mut manifest = Vec::new();
        let total = paths
            .iter()
            .map(|(index, _)| files[*index].blob.size())
            .sum();
        self.observer.progress(&format!(
            "downloading {}: {} of {tree}",
            self.place,
            match paths.len() {
                1 => "1 file".to_owned(),
                count => format!("{count} files"),
            }
        ));
        let progress = self
            .tracker
            .start(self.job, self.place.clone(), Some(total));
        for (index, path) in paths {
            let file = &files[index];
            let url = github::raw_url(http, &tree.repo, tree.commit, &file.path)
                .map_err(ErrorKind::Github)?;
            let failed = |reason| ErrorKind::Download {
                url: url.to_string(),
                reason,
            };
            let mut checked = BlobCheck::new(self.cache.pending()?, file.blob);
            http.download(&url, &mut checked, &progress)
                .map_err(failed)?;
            let pending = checked.finish().map_err(failed)?;
            let Blob::File { sha256, .. } = self.cache.store(pending, None)? else {
                return Err(ErrorKind::Cache("a download was not stored".into()).into());
            };
            manifest.push((path, sha256, file.mode));
        }
        let bytes = archive::manifest(manifest).map_err(ErrorKind::Cache)?;
        let blob = self.cache.store_bytes(&bytes, None)?;
        if let Blob::File { sha256, .. } = &blob {
            // A failure to record only costs the downloads next time.
            let _ = self
                .cache
                .set_record(&github::tree_checked_record(tree), sha256);
        }
        Ok(blob)
    }

    /// The client, or an error saying what an offline build lacks.
    fn online(&self, missing: &str) -> Result<&Http> {
        match self.http {
            Some(http) if !self.offline => Ok(http),
            _ => Err(ErrorKind::Offline(format!("{missing}: cannot fetch it offline")).into()),
        }
    }

    /// Says the download of `url` begins, and lists it until it ends.
    fn start(&self, url: &HttpsUrl, size: Option<u64>) -> Progress<'_> {
        self.observer
            .progress(&format!("downloading {}: {url}", self.place));
        self.tracker.start(self.job, self.place.clone(), size)
    }

    fn download(&self, http: &Http, url: &HttpsUrl, sha256: Sha256) -> Result<Blob> {
        let progress = self.start(url, None);
        let mut pending = self.cache.pending()?;
        http.download(url, &mut pending, &progress)
            .map_err(|reason| ErrorKind::Download {
                url: url.to_string(),
                reason,
            })?;
        self.cache.store(pending, Some(sha256))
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
