// SPDX-License-Identifier: 0BSD
//! The fetch phase: every job of the plan becomes a verified blob.
pub mod github;
pub mod http;

use std::{
    collections::BTreeMap,
    io,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use lzma_rust2::XzReader;

use self::{
    github::BlobCheck,
    http::{Http, Transport},
};
use crate::{
    Observer,
    blob::Blob,
    cache::Cache,
    error::{ErrorKind, Result, read},
    hash::{Hashed, Sha256},
    plan::{FetchJob, JobKey, Plan},
    recipe::{Limits, source::HttpsUrl},
    sys,
};

/// How many downloads run at once.
const WORKERS: usize = 4;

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
    let results: Mutex<Vec<Option<Result<Blob>>>> =
        Mutex::new(jobs.iter().map(|_| None).collect());
    let offline = matches!(network, Network::Offline);
    std::thread::scope(|scope| {
        for _ in 0..WORKERS.min(jobs.len()) {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some((_, job)) = jobs.get(index) else {
                        break;
                    };
                    let fetcher = Fetcher {
                        cache,
                        http: http.as_ref(),
                        offline,
                        limits: &plan.limits,
                        observer,
                    };
                    let result = fetcher.run(job).map_err(|error| error.at(&job.at));
                    if let Ok(mut results) = results.lock() {
                        results[index] = Some(result);
                    }
                }
            });
        }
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
    plan.jobs.values().any(|job| match &job.source {
        crate::recipe::source::FileSource::Url { sha256, .. } => cache.blob(*sha256).is_none(),
        crate::recipe::source::FileSource::Github { sha256, .. } => {
            sha256.is_none_or(|sha256| cache.blob(sha256).is_none())
        }
        crate::recipe::source::FileSource::GithubFile { file, .. } => {
            checked_blob(cache, file).is_none()
        }
        _ => false,
    })
}

/// The blob a github_file check approved before, if the cache still holds it.
fn checked_blob(cache: &Cache, file: &crate::recipe::source::GithubFile) -> Option<Blob> {
    let sha256: Sha256 = cache.record(&github::checked_record(file))?;
    cache.blob(sha256)
}

struct Fetcher<'a> {
    cache: &'a Cache,
    http: Option<&'a Http>,
    offline: bool,
    limits: &'a Limits,
    observer: &'a dyn Observer,
}

const NEEDS_SHA256: &str = "the release states no SHA-256 for the asset: give its sha256";

impl Fetcher<'_> {
    fn run(&self, job: &FetchJob) -> Result<Blob> {
        use crate::recipe::source::FileSource;
        match &job.source {
            FileSource::Path { path, sha256 } => {
                let path = path.as_path();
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
            FileSource::Inline { bytes, sha256 } => self.cache.store_bytes(bytes, *sha256),
            FileSource::InlineXz { compressed, sha256 } => {
                if let Some(blob) = sha256.and_then(|sha256| self.cache.blob(sha256)) {
                    return Ok(blob);
                }
                let mut pending = self.cache.pending()?;
                let mut reader = XzReader::new(&compressed[..], true);
                pending
                    .fill(&mut reader, self.limits.archive_member.0)
                    .map_err(|error| {
                        crate::error::recipe(format!("cannot decompress the inline_xz file: {error}"))
                    })?;
                self.cache.store(pending, *sha256)
            }
            FileSource::Url { url, sha256 } => {
                if let Some(blob) = self.cache.blob(*sha256) {
                    return Ok(blob);
                }
                let http = self.online(&format!("{url} is not in the cache"))?;
                self.download(http, url, *sha256)
            }
            FileSource::Github { asset, sha256 } => {
                if let Some(blob) = sha256.and_then(|sha256| self.cache.blob(sha256)) {
                    return Ok(blob);
                }
                let http = self.online(&match sha256 {
                    Some(_) => format!("the {asset} asset is not in the cache"),
                    None => format!(
                        "the {asset} asset needs a sha256 in the recipe to build offline"
                    ),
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
            FileSource::GithubFile { file, sha256 } => {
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
                self.observer.progress(&format!("downloading {url}"));
                let mut checked = BlobCheck::new(self.cache.pending()?, git_blob);
                http.download(&url, &mut checked)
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
                    let _ = self
                        .cache
                        .set_record(&github::checked_record(file), sha256);
                }
                Ok(blob)
            }
        }
    }

    /// The client, or an error saying what an offline build lacks.
    fn online(&self, missing: &str) -> Result<&Http> {
        match self.http {
            Some(http) if !self.offline => Ok(http),
            _ => Err(ErrorKind::Offline(format!("{missing}: cannot fetch it offline")).into()),
        }
    }

    fn download(&self, http: &Http, url: &HttpsUrl, sha256: Sha256) -> Result<Blob> {
        self.observer.progress(&format!("downloading {url}"));
        let mut pending = self.cache.pending()?;
        http.download(url, &mut pending)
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
