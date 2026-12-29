// SPDX-License-Identifier: 0BSD
//! Where a file comes from, and the values that name it.
use std::{fmt, path::PathBuf};

use base64::{Engine, engine::general_purpose::STANDARD};
use globset::GlobBuilder;
use nnn::nnn;
use schemars::JsonSchema;
use serde::Deserialize;
use url::Url;

use super::path::TreePath;

/// Base64 text as its bytes. Whitespace is ignored.
fn decode_base64(text: String) -> Result<Vec<u8>, String> {
    let compact: String = text.split_ascii_whitespace().collect();
    STANDARD
        .decode(compact)
        .map_err(|error| format!("invalid base64: {error}"))
}

/// Bytes written in the recipe as base64. Whitespace is ignored.
#[nnn(
    derive(Clone, Debug, PartialEq, Eq, Deserialize<String>, JsonSchema),
    nnn_derive(TryFrom<String = decode_base64>, Deref),
    attrs(schemars(extend("contentEncoding" = "base64"))),
)]
pub struct Base64(Vec<u8>);

/// How an `inline` file's lines end.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Newline {
    /// `\n`, as YAML reads it.
    #[default]
    Lf,
    /// `\r\n`: every `\n` becomes `\r\n`.
    Crlf,
}

impl Newline {
    /// The file's bytes: the text with its line ends converted.
    pub fn apply(self, text: &str) -> Vec<u8> {
        match self {
            Self::Lf => text.as_bytes().to_vec(),
            Self::Crlf => text.replace('\n', "\r\n").into_bytes(),
        }
    }
}

/// Whether `text` is a name GitHub uses as is in URLs: letters, digits, `.`,
/// `_`, `+` and `-`, and never `.` or `..` alone.
fn plain(text: &str) -> bool {
    !text.is_empty()
        && text != "."
        && text != ".."
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._+-".contains(&byte))
}

fn is_repo(text: &str) -> bool {
    text.split_once('/')
        .is_some_and(|(owner, name)| plain(owner) && plain(name))
}

/// A GitHub repository as owner/name, such as CTCaer/hekate.
#[nnn(
    derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, JsonSchema, derive_more::Display),
    nnn_derive(TryFrom, Deref),
    validators(
        predicate(with = is_repo, error_name = NotARepo)
            => "a GitHub repository is owner/name, such as CTCaer/hekate",
    ),
    attrs(schemars(extend("pattern" = "^[A-Za-z0-9._+-]+/[A-Za-z0-9._+-]+$"))),
)]
pub struct RepoName(String);

impl RepoName {
    pub fn owner(&self) -> &str {
        self.split_once('/').map_or("", |(owner, _)| owner)
    }

    pub fn name(&self) -> &str {
        self.split_once('/').map_or("", |(_, name)| name)
    }
}

/// A release's exact tag, such as v6.5.6: letters, digits, `.`, `_`, `+`
/// and `-`, so it goes into a URL as is.
#[nnn(
    derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, JsonSchema, derive_more::Display),
    nnn_derive(TryFrom, Deref),
    validators(
        predicate(with = |tag: &String| plain(tag), error_name = NotPlain)
            => "a release tag holds letters, digits, ., _, + and -",
    ),
    attrs(schemars(extend("pattern" = "^[A-Za-z0-9._+-]+$", "not" = {"enum": [".", ".."]}))),
)]
pub struct Tag(String);

/// A version range, such as `^1.12` or `>=2, <3`: it holds an operator, so
/// it is never mistaken for an exact tag.
fn version_range(text: &str) -> Option<semver::VersionReq> {
    if !text.contains(['^', '~', '<', '>', '=', '*', ',']) {
        return None;
    }
    semver::VersionReq::parse(text).ok()
}

fn is_tag_request(text: &str) -> bool {
    text == "latest" || plain(text) || version_range(text).is_some()
}

/// The release a recipe asks for: an exact tag, `latest` (the release
/// GitHub marks as latest), or a version range such as `^1.12`. The lock
/// records the tag `latest` or a range resolved to.
#[nnn(
    derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, JsonSchema, derive_more::Display),
    nnn_derive(TryFrom, Deref),
    validators(
        predicate(with = |text: &String| is_tag_request(text), error_name = NotATag)
            => "a release tag is an exact tag (letters, digits, ., _, + and -), `latest`, or a version range such as ^1.12",
    ),
    attrs(schemars(extend(
        "pattern" = "^(latest|[A-Za-z0-9._+-]+|[A-Za-z0-9.^~<>=*+-]+( *, *[A-Za-z0-9.^~<>=*+-]+)*)$"
    ))),
)]
pub struct TagRequest(String);

/// What a [`TagRequest`] asks for.
pub enum Release {
    Exact(Tag),
    Latest,
    Range(semver::VersionReq),
}

impl TagRequest {
    pub fn release(&self) -> Release {
        if self.as_str() == "latest" {
            return Release::Latest;
        }
        if let Some(range) = version_range(self) {
            return Release::Range(range);
        }
        // Checked when read: not `latest` nor a range, so plain.
        Tag::try_from(self.as_str().to_owned()).map_or(Release::Latest, Release::Exact)
    }
}

fn is_asset_pattern(text: &str) -> bool {
    if !text.contains(['*', '?', '[', '{']) {
        return plain(text);
    }
    text.bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"._+-*?[]{},!".contains(&byte))
        && asset_glob(text).is_some()
}

fn asset_glob(text: &str) -> Option<globset::GlobMatcher> {
    GlobBuilder::new(text)
        .literal_separator(true)
        .build()
        .ok()
        .map(|glob| glob.compile_matcher())
}

/// The asset's file name, or a glob (*, ?, [...], {a,b}) that must match
/// exactly one asset of the release.
#[nnn(
    derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, JsonSchema, derive_more::Display),
    nnn_derive(TryFrom, Deref),
    validators(
        predicate(with = is_asset_pattern, error_name = NotAnAsset)
            => "an asset is a file name, or a glob of letters, digits, ., _, +, - and *?[]{},!",
    ),
    attrs(schemars(extend("pattern" = "^[A-Za-z0-9._+*?\\[\\]{},!-]+$"))),
)]
pub struct AssetPattern(String);

impl AssetPattern {
    pub fn matches(&self, name: &str) -> bool {
        if self.contains(['*', '?', '[', '{']) {
            // Checked when read, so it compiles.
            asset_glob(self).is_some_and(|glob| glob.is_match(name))
        } else {
            self.as_str() == name
        }
    }
}

/// Whether `text` is names joined by `/`, never empty, `.` or `..`, with no
/// control character, nor whitespace when `blank` is false.
fn names(text: &str, blank: bool) -> bool {
    text.split('/').all(|name| {
        !name.is_empty()
            && name != "."
            && name != ".."
            && !name
                .chars()
                .any(|c| c.is_control() || (!blank && c.is_whitespace()))
    })
}

/// A file's path in the repository, as the repository lists it, such as
/// loader/loader.dol.
#[nnn(
    derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, JsonSchema, derive_more::Display),
    nnn_derive(TryFrom, Deref),
    validators(
        predicate(with = |text: &String| names(text, true), error_name = NotAPath)
            => "a path in a repository is names joined by /, never empty, . or ..",
    ),
    attrs(schemars(extend("pattern" = "^[^/]+(/[^/]+)*$", "not" = {"pattern": "(^|/)\\.{1,2}(/|$)"}))),
)]
pub struct RepoPath(String);

fn tree_glob(text: &str) -> Option<globset::GlobMatcher> {
    GlobBuilder::new(text)
        .literal_separator(true)
        .build()
        .ok()
        .map(|glob| glob.compile_matcher())
}

fn is_tree_glob(text: &str) -> bool {
    !text.is_empty() && !text.starts_with('/') && !text.contains('\\') && tree_glob(text).is_some()
}

/// A glob over the paths of a repository's files, as the repository lists
/// them, such as `SaltySD/plugins/*/patches/{0100A,0100B}/*.yaml`. `*` stays
/// within a folder; `**` crosses folders.
#[nnn(
    derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, JsonSchema, derive_more::Display),
    nnn_derive(TryFrom, Deref),
    validators(
        predicate(with = |text: &String| is_tree_glob(text), error_name = NotATreeGlob)
            => "a path glob is relative to the repository's root, such as dir/**/*.ini",
    ),
    attrs(schemars(extend("pattern" = "^[^/\\\\]"))),
)]
pub struct TreeGlob(String);

impl TreeGlob {
    pub fn is_match(&self, path: &str) -> bool {
        // Checked when read, so it compiles.
        tree_glob(self).is_some_and(|glob| glob.is_match(path))
    }
}

/// A branch the commit must be on, such as master.
#[nnn(
    derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, JsonSchema, derive_more::Display),
    nnn_derive(TryFrom, Deref),
    validators(
        predicate(with = |text: &String| names(text, false), error_name = NotABranch)
            => "a branch is names joined by /, with no space",
    ),
    attrs(schemars(extend("pattern" = "^[^/\\s]+(/[^/\\s]+)*$"))),
)]
pub struct Branch(String);

/// A file on the building machine, relative to the recipe's folder. With a
/// trailing `/`, a folder.
#[nnn(
    derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, JsonSchema),
    nnn_derive(TryFrom, Deref),
    validators(
        predicate(with = |path: &PathBuf| !path.as_os_str().is_empty(), error_name = Empty)
            => "a path cannot be empty",
    ),
    attrs(schemars(extend("minLength" = 1))),
)]
pub struct LocalPath(PathBuf);

impl LocalPath {
    /// Whether it names a folder: it ends with a `/`.
    pub fn is_folder(&self) -> bool {
        self.as_os_str()
            .to_str()
            .and_then(|text| text.chars().last())
            .is_some_and(std::path::is_separator)
    }
}

/// A file's path inside the archive, as the archive lists it, such as
/// uneoboot.dol or apps/x/boot.dol. It is read as a tree path, so it can
/// never leave the tree.
#[nnn(
    derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize<String>, JsonSchema, derive_more::Display),
    nnn_derive(TryFrom<String = TreePath::parse_member_file>, Deref),
    validators(
        predicate(with = |path: &TreePath| !path.is_root(), error_name = Root)
            => "`member` names one file, not the archive's root",
    ),
    attrs(
        // As the archive lists it: without a tree path's leading `/`.
        display("{}", _0.names().join("/")),
        schemars(extend(
            "pattern" = "^[^/\\\\]+(/[^/\\\\]+)*$",
            "not" = {"pattern": "(^|/)\\.{1,2}(/|$)|^[A-Za-z]:"}
        )),
    ),
)]
pub struct ArchivePath(TreePath);

/// A commit's full hash as its bytes.
fn full_commit_hash(text: String) -> Result<[u8; 20], String> {
    let mut hash = [0; 20];
    hex::decode_to_slice(&text, &mut hash).map_err(|_| {
        format!("a commit is its full 40-digit hash, not {text:?}: a branch, tag or short hash could move")
    })?;
    Ok(hash)
}

/// The commit's full 40-digit hash: a branch, tag or short hash could move.
#[nnn(
    derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize<String>, JsonSchema, derive_more::Display),
    nnn_derive(TryFrom<String = full_commit_hash>),
    attrs(
        display("{}", hex::encode(_0)),
        schemars(extend("pattern" = "^[0-9a-fA-F]{40}$")),
    ),
)]
pub struct Commit([u8; 20]);

fn is_plain(url: &Url) -> bool {
    url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

fn is_plain_https(url: &Url) -> bool {
    url.scheme() == "https" && is_plain(url)
}

fn is_plain_download(url: &Url) -> bool {
    matches!(url.scheme(), "https" | "http") && is_plain(url)
}

/// A `url` source's URL: HTTPS, or plain HTTP for servers that offer
/// nothing else, with no user, password or fragment. Its `sha256` is
/// required, so plain HTTP cannot change what is placed.
#[nnn(
    derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, JsonSchema, derive_more::Display),
    nnn_derive(TryFrom, FromStr, Deref),
    validators(
        predicate(with = is_plain_download, error_name = NotPlainHttp)
            => "a download must use HTTPS or HTTP, with no user, password or fragment",
    ),
    attrs(schemars(extend("pattern" = "^https?://[^@#/]+(/[^#]*)?$"))),
)]
pub struct DownloadUrl(Url);

/// An HTTPS URL, with no user, password or fragment. The only way to make
/// one checks it, so code that holds one never checks again.
#[nnn(
    derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, JsonSchema, derive_more::Display),
    nnn_derive(TryFrom, FromStr, Deref),
    validators(
        predicate(with = is_plain_https, error_name = NotPlainHttps)
            => "a download must use HTTPS, with no user, password or fragment",
    ),
    attrs(schemars(extend("pattern" = "^https://[^@#/]+(/[^#]*)?$"))),
)]
pub struct HttpsUrl(Url);

fn is_drive_id(text: &str) -> bool {
    text.len() >= 10
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
}

/// A Google Drive file's id: the part after /file/d/ in its link, such as
/// 1IAOjlMG0AE7Gq8tiint5nRJvBG5FHPCP.
#[nnn(
    derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, JsonSchema, derive_more::Display),
    nnn_derive(TryFrom, Deref),
    validators(
        predicate(with = is_drive_id, error_name = NotADriveId)
            => "a Google Drive id is the letters, digits, _ and - after /file/d/ in the file's link",
    ),
    attrs(schemars(extend("pattern" = "^[A-Za-z0-9_-]{10,}$"))),
)]
pub struct DriveId(String);

/// An asset of a tagged GitHub release.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GithubAsset {
    /// Repository as owner/name, such as Atmosphere-NX/Atmosphere.
    pub repo: RepoName,
    /// The release's exact tag, such as 1.12.3, or `latest`, or a version
    /// range such as ^1.12, which the lock pins.
    pub tag: TagRequest,
    /// The asset's name, or a glob matching exactly one asset, such as
    /// "atmosphere-*+hbmenu-3.6.1.zip".
    pub asset: AssetPattern,
}

impl fmt::Display for GithubAsset {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "github {} {} {}",
            self.repo,
            self.tag,
            self.asset.as_str()
        )
    }
}

/// A file of a GitHub repository at a commit. The download is checked
/// against the file the commit records.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GithubFile {
    /// Repository as owner/name, such as FIX94/Nintendont.
    pub repo: RepoName,
    /// The commit's full 40-digit hash.
    pub commit: Commit,
    /// The file's path in the repository, as the repository lists it.
    pub path: RepoPath,
    /// A branch the commit must be on, checked with one more request. The file
    /// still comes from the commit.
    pub branch: Option<Branch>,
}

impl fmt::Display for GithubFile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "github_file {} {} {}",
            self.repo, self.commit, self.path
        )
    }
}

/// The files of a GitHub repository at a commit that a glob matches, read
/// as an archive whose paths are the repository's. Each download is checked
/// against the file the commit records.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GithubTree {
    /// Repository as owner/name, such as masagrator/FPSLocker-Warehouse.
    pub repo: RepoName,
    /// The commit's full 40-digit hash.
    pub commit: Commit,
    /// The files to take: a glob over their paths in the repository.
    pub path: TreeGlob,
}

impl fmt::Display for GithubTree {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "github_tree {} {} {}",
            self.repo, self.commit, self.path
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_globs_match_whole_names() {
        let pattern = AssetPattern::try_from("atmosphere-*+hbmenu-3.6.1.zip".to_owned()).unwrap();
        assert!(pattern.matches("atmosphere-1.12.3-master-5a18bc2f0+hbl-2.4.5+hbmenu-3.6.1.zip"));
        assert!(!pattern.matches("fusee.bin"));
        let plain = AssetPattern::try_from("fusee.bin".to_owned()).unwrap();
        assert!(plain.matches("fusee.bin"));
        assert!(AssetPattern::try_from("../x".to_owned()).is_err());
    }

    #[test]
    fn a_tag_is_exact_latest_or_a_range() {
        let request = |text: &str| TagRequest::try_from(text.to_owned());
        assert!(
            matches!(request("v6.5.6").unwrap().release(), Release::Exact(tag) if tag.as_str() == "v6.5.6")
        );
        assert!(matches!(
            request("1.12").unwrap().release(),
            Release::Exact(_)
        ));
        assert!(matches!(
            request("latest").unwrap().release(),
            Release::Latest
        ));
        assert!(matches!(
            request("^1.12").unwrap().release(),
            Release::Range(_)
        ));
        assert!(matches!(
            request(">=2, <3").unwrap().release(),
            Release::Range(_)
        ));
        for bad in ["v1 beta", "^x", "a/b", ""] {
            assert!(request(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn urls_are_https_without_credentials() {
        assert!("https://example.org/a.zip".parse::<HttpsUrl>().is_ok());
        for bad in [
            "http://example.org/a",
            "https://user@example.org/a",
            "https://example.org/a#x",
            "file:///etc/passwd",
        ] {
            assert!(bad.parse::<HttpsUrl>().is_err(), "{bad}");
        }
    }

    #[test]
    fn a_url_source_may_use_plain_http() {
        for good in ["https://example.org/a.zip", "http://example.org/a.zip"] {
            assert!(good.parse::<DownloadUrl>().is_ok(), "{good}");
        }
        for bad in [
            "ftp://example.org/a",
            "http://user@example.org/a",
            "http://example.org/a#x",
            "file:///etc/passwd",
        ] {
            assert!(bad.parse::<DownloadUrl>().is_err(), "{bad}");
        }
    }

    #[test]
    fn tree_globs_match_repository_paths() {
        let glob = TreeGlob::try_from("a/{x,y}/*.yaml".to_owned()).unwrap();
        assert!(glob.is_match("a/x/1.yaml"));
        assert!(!glob.is_match("a/x/deeper/1.yaml"));
        assert!(!glob.is_match("a/z/1.yaml"));
        for bad in ["", "/a/*", "a\\b", "a/[x"] {
            assert!(TreeGlob::try_from(bad.to_owned()).is_err(), "{bad}");
        }
    }

    #[test]
    fn drive_ids_are_only_the_id() {
        assert!(DriveId::try_from("1IAOjlMG0AE7Gq8tiint5nRJvBG5FHPCP".to_owned()).is_ok());
        for bad in [
            "https://drive.google.com/file/d/1IAOjlMG0AE7Gq8tiint5nRJvBG5FHPCP",
            "1IAOjlMG0AE7Gq8tiint5nRJvBG5FHPCP&x=y",
            "short",
        ] {
            assert!(DriveId::try_from(bad.to_owned()).is_err(), "{bad}");
        }
    }

    #[test]
    fn crlf_converts_every_line_end() {
        assert_eq!(Newline::Crlf.apply("a\nb\n"), b"a\r\nb\r\n");
        assert_eq!(Newline::Lf.apply("a\nb"), b"a\nb");
    }
}
