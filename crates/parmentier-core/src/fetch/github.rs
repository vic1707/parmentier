// SPDX-License-Identifier: 0BSD
//! Assets of tagged GitHub releases, and files of repositories at a commit.
use std::{
    collections::BTreeMap,
    io::{self, Write},
    path::PathBuf,
};

use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use super::http::{Failure, Http};
use crate::{
    archive::FILE_MODE,
    cache::Cache,
    hash::Sha256,
    recipe::source::{Branch, Commit, GithubAsset, GithubFile, GithubTree, HttpsUrl, RepoName},
};

/// Largest release metadata read.
const RELEASE_BYTES: u64 = 4 << 20;
/// Largest tree listing read: GitHub stops listing at 7 MB.
const TREE_BYTES: u64 = 8 << 20;
/// Largest comparison read: one commit is asked for, but changed files are listed too.
const COMPARISON_BYTES: u64 = 16 << 20;

/// A release asset: where it downloads from, and the SHA-256 GitHub states.
pub(crate) struct Release {
    pub name: String,
    pub url: HttpsUrl,
    /// GitHub records digests for assets uploaded since June 2025.
    pub sha256: Option<Sha256>,
}

#[derive(Deserialize)]
struct ReleaseMetadata {
    assets: Vec<AssetMetadata>,
}

#[derive(Deserialize)]
struct AssetMetadata {
    name: String,
    digest: Option<String>,
}

/// `text` for a URL path: `/` kept, and every byte but letters, digits, `-`,
/// `.`, `_` and `~` percent-encoded.
fn url_path(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                char::from(byte).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// Finds the one asset of the release that the recipe's name or glob matches.
pub(crate) fn find_asset(http: &Http, asset: &GithubAsset) -> Result<Release, Failure> {
    let (repo, tag) = (&asset.repo, &asset.tag);
    let transport = http.transport();
    let url = transport
        .github_api
        .join(&format!("repos/{repo}/releases/tags/{tag}"))?;
    let metadata = http
        .fetch(&url, RELEASE_BYTES)
        .map_err(|error| format!("cannot read the {repo} release {tag}: {error}"))?;
    let release: ReleaseMetadata = serde_json::from_slice(&metadata).map_err(|error| {
        format!("GitHub sent invalid metadata for the {repo} release {tag}: {error}")
    })?;
    let mut matching = release
        .assets
        .iter()
        .filter(|candidate| asset.asset.matches(&candidate.name));
    let (Some(found), None) = (matching.next(), matching.next()) else {
        let names = |assets: Vec<&AssetMetadata>| {
            let mut names: Vec<&str> = assets.iter().map(|asset| asset.name.as_str()).collect();
            names.sort_unstable();
            names.join(", ")
        };
        let matching: Vec<&AssetMetadata> = release
            .assets
            .iter()
            .filter(|candidate| asset.asset.matches(&candidate.name))
            .collect();
        return Err(if matching.is_empty() {
            format!(
                "the {repo} release {tag} has no asset matching {}. Its assets: {}",
                asset.asset.as_str(),
                names(release.assets.iter().collect())
            )
        } else {
            format!(
                "{} matches several assets of the {repo} release {tag}: {}. It must match one",
                asset.asset.as_str(),
                names(matching)
            )
        });
    };
    let sha256 = found
        .digest
        .as_deref()
        .and_then(|digest| digest.strip_prefix("sha256:"))
        .and_then(|hex| hex.parse().ok());
    Ok(Release {
        name: found.name.clone(),
        url: transport.github_download.join(&format!(
            "{repo}/releases/download/{tag}/{}",
            url_path(&found.name)
        ))?,
        sha256,
    })
}

/// A file as the commit records it: its git object hash (SHA-1) and size.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GitBlob {
    sha1: [u8; 20],
    size: u64,
}

impl GitBlob {
    pub(crate) fn size(self) -> u64 {
        self.size
    }
}

/// A file of a commit that a github_tree takes.
pub(crate) struct TreeFile {
    pub path: String,
    pub blob: GitBlob,
    /// 0755 for a file git records as executable, 0644 otherwise.
    pub mode: u32,
}

/// One path of a commit's tree, as GitHub lists it and the cache keeps it.
#[derive(Clone, Deserialize, Serialize)]
struct TreeEntry {
    mode: String,
    #[serde(rename = "type")]
    kind: String,
    sha: String,
    size: Option<u64>,
}

#[derive(Deserialize)]
struct TreeMetadata {
    tree: Vec<TreeListing>,
    truncated: bool,
}

#[derive(Deserialize)]
struct TreeListing {
    path: String,
    #[serde(flatten)]
    entry: TreeEntry,
}

#[derive(Deserialize)]
struct Comparison {
    status: String,
}

/// The files of one commit, by path.
type Tree = BTreeMap<String, TreeEntry>;

fn owner_and_name(repo: &RepoName) -> PathBuf {
    PathBuf::from(repo.owner()).join(repo.name())
}

/// Where the cache keeps the listing of a commit's tree. A commit never changes.
fn tree_record(repo: &RepoName, commit: Commit) -> PathBuf {
    PathBuf::from("github/trees")
        .join(owner_and_name(repo))
        .join(format!("{commit}.json"))
}

/// Where the cache records which blob was checked against a commit's file
/// (and the branch, when one is named).
pub(crate) fn checked_record(file: &GithubFile) -> PathBuf {
    let mut key = file.path.as_str().as_bytes().to_vec();
    if let Some(branch) = &file.branch {
        key.push(0);
        key.extend_from_slice(branch.as_str().as_bytes());
    }
    PathBuf::from("github/checked")
        .join(owner_and_name(&file.repo))
        .join(file.commit.to_string())
        .join(Sha256::of(&key).hex())
}

/// Where the cache records the files a github_tree's glob matched, as the
/// SHA-256 of their manifest.
pub(crate) fn tree_checked_record(tree: &GithubTree) -> PathBuf {
    PathBuf::from("github/tree-checked")
        .join(owner_and_name(&tree.repo))
        .join(tree.commit.to_string())
        .join(Sha256::of(tree.path.as_bytes()).hex())
}

/// Where the file downloads from.
pub(crate) fn file_url(http: &Http, file: &GithubFile) -> Result<HttpsUrl, Failure> {
    raw_url(http, &file.repo, file.commit, file.path.as_str())
}

/// Where a file of a commit downloads from.
pub(crate) fn raw_url(
    http: &Http,
    repo: &RepoName,
    commit: Commit,
    path: &str,
) -> Result<HttpsUrl, Failure> {
    http.transport()
        .github_raw
        .join(&format!("{repo}/{commit}/{}", url_path(path)))
}

/// What an entry of a commit's tree is when it is not a regular file.
fn not_regular(entry: &TreeEntry) -> Option<&'static str> {
    match (entry.kind.as_str(), entry.mode.as_str()) {
        ("blob", "100644" | "100755") => None,
        ("blob", "120000") => Some("a symbolic link"),
        ("tree", _) => Some("a folder"),
        ("commit", _) => Some("a submodule"),
        _ => Some("not a regular file"),
    }
}

fn git_blob(path: &str, entry: &TreeEntry) -> Result<GitBlob, Failure> {
    let mut sha1 = [0; 20];
    hex::decode_to_slice(&entry.sha, &mut sha1)
        .map_err(|_| format!("GitHub lists an invalid hash for {path}"))?;
    Ok(GitBlob {
        sha1,
        size: entry
            .size
            .ok_or_else(|| format!("GitHub lists no size for {path}"))?,
    })
}

/// The files of the commit that the glob matches. Folders are left out; a
/// link or a submodule the glob matches is refused.
pub(crate) fn find_tree(
    http: &Http,
    cache: &Cache,
    tree: &GithubTree,
) -> Result<Vec<TreeFile>, Failure> {
    let (repo, commit) = (&tree.repo, tree.commit);
    let mut files = Vec::new();
    for (path, entry) in self::tree(http, cache, repo, commit)? {
        if entry.kind == "tree" || !tree.path.is_match(&path) {
            continue;
        }
        if let Some(what) = not_regular(&entry) {
            return Err(format!(
                "{path} in the {repo} commit {commit} is {what}, which is refused"
            ));
        }
        files.push(TreeFile {
            blob: git_blob(&path, &entry)?,
            mode: if entry.mode == "100755" {
                0o755
            } else {
                FILE_MODE
            },
            path,
        });
    }
    if files.is_empty() {
        return Err(format!(
            "no file of the {repo} commit {commit} matches {}",
            tree.path
        ));
    }
    Ok(files)
}

/// The file as the commit records it, from GitHub's listing of the commit's tree.
pub(crate) fn find_file(http: &Http, cache: &Cache, file: &GithubFile) -> Result<GitBlob, Failure> {
    let (repo, commit, path) = (&file.repo, file.commit, file.path.as_str());
    let tree = tree(http, cache, repo, commit)?;
    let Some(entry) = tree.get(path) else {
        let hint = if path.contains('%') {
            ": give the path as the repository lists it, not URL-encoded"
        } else {
            ""
        };
        return Err(format!(
            "the {repo} commit {commit} has no file {path}{hint}"
        ));
    };
    if let Some(what) = not_regular(entry) {
        return Err(format!("{path} in the {repo} commit {commit} is {what}"));
    }
    if let Some(branch) = &file.branch {
        check_branch(http, repo, commit, branch)?;
    }
    git_blob(path, entry)
}

/// Refuses a commit that is not on `branch`, as GitHub compares them.
fn check_branch(
    http: &Http,
    repo: &RepoName,
    commit: Commit,
    branch: &Branch,
) -> Result<(), Failure> {
    let url = http.transport().github_api.join(&format!(
        "repos/{repo}/compare/{}...{commit}?per_page=1",
        url_path(branch.as_str())
    ))?;
    let branch = branch.as_str();
    let comparison = http.fetch(&url, COMPARISON_BYTES).map_err(|error| {
        format!("cannot compare the {repo} branch {branch} with {commit}: {error}")
    })?;
    let comparison: Comparison = serde_json::from_slice(&comparison).map_err(|error| {
        format!("GitHub sent an invalid comparison of the {repo} branch {branch}: {error}")
    })?;
    // The commit is on the branch when the branch is it or has moved past it.
    if matches!(comparison.status.as_str(), "identical" | "behind") {
        Ok(())
    } else {
        Err(format!(
            "the {repo} commit {commit} is not on the branch {branch}"
        ))
    }
}

fn tree(http: &Http, cache: &Cache, repo: &RepoName, commit: Commit) -> Result<Tree, Failure> {
    let record = tree_record(repo, commit);
    if let Some(tree) = cache.record::<Tree>(&record) {
        return Ok(tree);
    }
    let url = http
        .transport()
        .github_api
        .join(&format!("repos/{repo}/git/trees/{commit}?recursive=1"))?;
    let listing = http
        .fetch(&url, TREE_BYTES)
        .map_err(|error| format!("cannot list the files of the {repo} commit {commit}: {error}"))?;
    let listing: TreeMetadata = serde_json::from_slice(&listing).map_err(|error| {
        format!("GitHub sent an invalid file list for the {repo} commit {commit}: {error}")
    })?;
    if listing.truncated {
        return Err(format!(
            "GitHub lists the {repo} commit {commit} only in part: the repository is too large"
        ));
    }
    let tree: Tree = listing
        .tree
        .into_iter()
        .map(|item| (item.path, item.entry))
        .collect();
    // A failure to record only costs a request next time.
    let _ = cache.set_record(&record, &tree);
    Ok(tree)
}

/// A writer that checks what passes through against a file the commit records.
pub(crate) struct BlobCheck<W> {
    inner: W,
    expected: GitBlob,
    digest: Sha1,
    written: u64,
}

impl<W: Write> BlobCheck<W> {
    pub(crate) fn new(inner: W, expected: GitBlob) -> Self {
        // Git hashes a file with a header giving its type and size.
        let mut digest = Sha1::new();
        digest.update(format!("blob {}\0", expected.size).as_bytes());
        Self {
            inner,
            expected,
            digest,
            written: 0,
        }
    }

    /// The inner writer, once everything written is the commit's file.
    pub(crate) fn finish(self) -> Result<W, Failure> {
        let sha1: [u8; 20] = self.digest.finalize().into();
        if self.written == self.expected.size && sha1 == self.expected.sha1 {
            Ok(self.inner)
        } else {
            Err("the download does not match the file the commit records".into())
        }
    }
}

impl<W: Write> Write for BlobCheck<W> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let written = self.inner.write(buffer)?;
        self.digest.update(&buffer[..written]);
        self.written += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_hashes_a_blob_with_its_header() {
        // `printf hello | git hash-object --stdin`
        let mut sha1 = [0; 20];
        hex::decode_to_slice("b6fc4c620b67d95f953a5c1c1230aaab5db5a1b0", &mut sha1).unwrap();
        let mut check = BlobCheck::new(Vec::new(), GitBlob { sha1, size: 5 });
        check.write_all(b"hello").unwrap();
        assert_eq!(check.finish().unwrap(), b"hello");
        let mut check = BlobCheck::new(Vec::new(), GitBlob { sha1, size: 5 });
        check.write_all(b"hellO").unwrap();
        assert!(check.finish().is_err());
    }

    #[test]
    fn url_paths_escape_everything_unusual() {
        assert_eq!(url_path("a b/c%d.ini"), "a%20b/c%25d.ini");
    }
}
