// SPDX-License-Identifier: 0BSD
//! Where a file comes from, and the values that name it.
use std::{borrow::Cow, fmt, path::PathBuf};

use super::path::TreePath;

use base64::{Engine, engine::general_purpose::STANDARD};
use globset::{Glob, GlobBuilder};
use reqwest::Url;
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer};

use crate::hash::Sha256;

/// A file's source, with the SHA-256 it must have where the source allows
/// or needs one.
#[derive(Clone, Debug)]
pub enum FileSource {
    /// A local file, relative to the recipe.
    Path {
        path: LocalPath,
        sha256: Option<Sha256>,
    },
    /// A download, which nothing but its SHA-256 vouches for.
    Url { url: HttpsUrl, sha256: Sha256 },
    /// The file itself, from base64.
    Inline {
        bytes: Vec<u8>,
        sha256: Option<Sha256>,
    },
    /// The file xz-compressed, then base64. The SHA-256 is the decompressed
    /// file's.
    InlineXz {
        compressed: Vec<u8>,
        sha256: Option<Sha256>,
    },
    /// A tagged GitHub release's asset.
    Github {
        asset: GithubAsset,
        sha256: Option<Sha256>,
    },
    /// A file of a GitHub repository at a commit.
    GithubFile {
        file: GithubFile,
        sha256: Option<Sha256>,
    },
}

impl FileSource {
    pub fn sha256(&self) -> Option<Sha256> {
        match self {
            Self::Url { sha256, .. } => Some(*sha256),
            Self::Path { sha256, .. }
            | Self::Inline { sha256, .. }
            | Self::InlineXz { sha256, .. }
            | Self::Github { sha256, .. }
            | Self::GithubFile { sha256, .. } => *sha256,
        }
    }
}

/// The source as the recipe names it, for errors and notices.
impl fmt::Display for FileSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Path { path, .. } => write!(formatter, "path {}", path.as_path().display()),
            Self::Url { url, .. } => write!(formatter, "url {url}"),
            Self::Inline { bytes, .. } => write!(formatter, "inline {}", Shown(bytes)),
            Self::InlineXz { compressed, .. } => {
                write!(formatter, "inline_xz {}", Shown(compressed))
            }
            Self::Github { asset, .. } => write!(formatter, "{asset}"),
            Self::GithubFile { file, .. } => write!(formatter, "{file}"),
        }
    }
}

/// The start of inline bytes, as base64, which a search of the recipe finds.
struct Shown<'a>(&'a [u8]);

impl fmt::Display for Shown<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Nine bytes are twelve base64 characters, with no padding.
        let shown = STANDARD.encode(&self.0[..self.0.len().min(9)]);
        let more = if self.0.len() > 9 { "…" } else { "" };
        write!(formatter, "{shown}{more}")
    }
}

/// Bytes written in the recipe as base64. Whitespace is ignored.
#[derive(Clone, Debug)]
pub struct Base64(pub Vec<u8>);

impl<'de> Deserialize<'de> for Base64 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        let compact: String = text.split_ascii_whitespace().collect();
        STANDARD
            .decode(compact)
            .map(Self)
            .map_err(|error| serde::de::Error::custom(format!("invalid base64: {error}")))
    }
}

impl JsonSchema for Base64 {
    fn schema_name() -> Cow<'static, str> {
        "Base64".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({"type": "string", "contentEncoding": "base64"})
    }
}

/// How a `text` file's lines end.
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

/// A GitHub repository, as `owner/name`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(try_from = "String")]
pub struct RepoName {
    owner: String,
    name: String,
}

impl RepoName {
    pub fn owner(&self) -> &str {
        &self.owner
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

impl TryFrom<String> for RepoName {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        match text.split_once('/') {
            Some((owner, name)) if plain(owner) && plain(name) => Ok(Self {
                owner: owner.to_owned(),
                name: name.to_owned(),
            }),
            _ => Err(format!("a GitHub repository is owner/name, not {text:?}")),
        }
    }
}

impl fmt::Display for RepoName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}/{}", self.owner, self.name)
    }
}

impl JsonSchema for RepoName {
    fn schema_name() -> Cow<'static, str> {
        "RepoName".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "A GitHub repository as owner/name, such as CTCaer/hekate.",
            "type": "string",
            "pattern": "^[A-Za-z0-9._+-]+/[A-Za-z0-9._+-]+$"
        })
    }
}

/// A release tag: letters, digits, `.`, `_`, `+` and `-`, so it goes into a
/// URL as is. Floating tags wait for the lockfile.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(try_from = "String")]
pub struct Tag(String);

impl TryFrom<String> for Tag {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        if text == "latest" {
            return Err(
                "`latest` would change under the recipe: give the release's tag".to_owned(),
            );
        }
        if !plain(&text) {
            return Err(format!(
                "unsupported release tag {text:?}: give one exact tag, not a range"
            ));
        }
        Ok(Self(text))
    }
}

impl Tag {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Tag {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl JsonSchema for Tag {
    fn schema_name() -> Cow<'static, str> {
        "Tag".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "The release's exact tag, such as v6.5.6.",
            "type": "string",
            "pattern": "^[A-Za-z0-9._+-]+$",
            "not": {"enum": [".", "..", "latest"]}
        })
    }
}

/// A release asset's name, or a glob that must match exactly one asset.
#[derive(Clone, Debug)]
pub struct AssetPattern {
    text: String,
    /// Checked when read. Compiling it again to match is cheap and cannot fail.
    glob: Option<Glob>,
}

impl PartialEq for AssetPattern {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
    }
}

impl Eq for AssetPattern {}

impl PartialOrd for AssetPattern {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for AssetPattern {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.text.cmp(&other.text)
    }
}

impl std::hash::Hash for AssetPattern {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.text.hash(state);
    }
}

impl AssetPattern {
    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn matches(&self, name: &str) -> bool {
        match &self.glob {
            Some(glob) => glob.compile_matcher().is_match(name),
            None => self.text == name,
        }
    }
}

impl<'de> Deserialize<'de> for AssetPattern {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::try_from(text).map_err(serde::de::Error::custom)
    }
}

impl TryFrom<String> for AssetPattern {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let is_glob = text.contains(['*', '?', '[', '{']);
        let allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"._+-*?[]{},!".contains(&byte);
        if !is_glob {
            if !plain(&text) {
                return Err(format!("unsupported asset name {text:?}"));
            }
            return Ok(Self { text, glob: None });
        }
        if text.is_empty() || !text.bytes().all(allowed) {
            return Err(format!("unsupported asset glob {text:?}"));
        }
        let glob = GlobBuilder::new(&text)
            .literal_separator(true)
            .build()
            .map_err(|error| format!("invalid asset glob {text:?}: {error}"))?;
        Ok(Self {
            text,
            glob: Some(glob),
        })
    }
}

impl JsonSchema for AssetPattern {
    fn schema_name() -> Cow<'static, str> {
        "AssetPattern".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "The asset's file name, or a glob (*, ?, [...], {a,b}) that must match exactly one asset of the release.",
            "type": "string",
            "pattern": "^[A-Za-z0-9._+*?\\[\\]{},!-]+$"
        })
    }
}

/// A path inside a repository or an archive, as it lists it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(try_from = "String")]
pub struct RepoPath(String);

impl RepoPath {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for RepoPath {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let name = |name: &str| {
            !name.is_empty() && name != "." && name != ".." && !name.chars().any(char::is_control)
        };
        if text.split('/').all(name) {
            Ok(Self(text))
        } else {
            Err(format!(
                "{text:?} is not a path: names joined by /, never empty, . or .."
            ))
        }
    }
}

impl fmt::Display for RepoPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl JsonSchema for RepoPath {
    fn schema_name() -> Cow<'static, str> {
        "RepoPath".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "A file's path as the repository or archive lists it, such as loader/loader.dol.",
            "type": "string",
            "pattern": "^[^/]+(/[^/]+)*$",
            "not": {"pattern": "(^|/)\\.{1,2}(/|$)"}
        })
    }
}

/// A file on the building machine, relative to the recipe's folder.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(try_from = "PathBuf")]
pub struct LocalPath(PathBuf);

impl LocalPath {
    pub fn as_path(&self) -> &std::path::Path {
        &self.0
    }

    /// The path, starting at `base` when it is relative.
    #[must_use]
    pub(crate) fn under(&self, base: &std::path::Path) -> Self {
        Self(base.join(&self.0))
    }
}

impl TryFrom<PathBuf> for LocalPath {
    type Error = String;

    fn try_from(path: PathBuf) -> Result<Self, String> {
        if path.as_os_str().is_empty() {
            Err("a path cannot be empty".to_owned())
        } else {
            Ok(Self(path))
        }
    }
}

impl JsonSchema for LocalPath {
    fn schema_name() -> Cow<'static, str> {
        "LocalPath".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "A file on the building machine, relative to the recipe's folder.",
            "type": "string",
            "minLength": 1
        })
    }
}

/// A file inside an archive, as the recipe names it: names joined by `/`,
/// read as a tree path so it can never leave the tree.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(try_from = "String")]
pub struct ArchivePath(TreePath);

impl ArchivePath {
    pub fn path(&self) -> &TreePath {
        &self.0
    }
}

impl TryFrom<String> for ArchivePath {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        if text.contains('\\') {
            return Err(format!("{text:?} holds a \\: separate folders with /"));
        }
        let path = TreePath::parse_member(&text)?;
        if path.is_root() || text.ends_with('/') {
            return Err(format!("{text:?} is a folder: `member` names one file"));
        }
        Ok(Self(path))
    }
}

/// As the archive lists it: without the leading `/` of a tree path.
impl fmt::Display for ArchivePath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0.names().join("/"))
    }
}

impl JsonSchema for ArchivePath {
    fn schema_name() -> Cow<'static, str> {
        "ArchivePath".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "A file's path inside the archive, as the archive lists it, such as uneoboot.dol or apps/x/boot.dol.",
            "type": "string",
            "pattern": "^[^/\\\\]+(/[^/\\\\]+)*$",
            "not": {"pattern": "(^|/)\\.{1,2}(/|$)|^[A-Za-z]:"}
        })
    }
}

/// A commit's full hash.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Commit(pub [u8; 20]);

impl<'de> Deserialize<'de> for Commit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        let mut hash = [0; 20];
        hex::decode_to_slice(&text, &mut hash).map_err(|_| {
            serde::de::Error::custom(format!(
                "a commit is its full 40-digit hash, not {text:?}: a branch, tag or short hash could move"
            ))
        })?;
        Ok(Self(hash))
    }
}

impl fmt::Display for Commit {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&hex::encode(self.0))
    }
}

impl JsonSchema for Commit {
    fn schema_name() -> Cow<'static, str> {
        "Commit".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "The commit's full 40-digit hash: a branch, tag or short hash could move.",
            "type": "string",
            "pattern": "^[0-9a-fA-F]{40}$"
        })
    }
}

/// An HTTPS URL with a host, and no user, password or fragment. The only
/// way to make one checks it, so code that holds one never checks again.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(try_from = "String")]
pub struct HttpsUrl(Url);

impl HttpsUrl {
    pub fn as_url(&self) -> &Url {
        &self.0
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl TryFrom<Url> for HttpsUrl {
    type Error = String;

    fn try_from(url: Url) -> Result<Self, String> {
        let plain = url.scheme() == "https"
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none();
        if plain {
            Ok(Self(url))
        } else {
            Err(format!(
                "{url}: a download must use HTTPS, with no user, password or fragment"
            ))
        }
    }
}

impl TryFrom<String> for HttpsUrl {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let url = Url::parse(&text).map_err(|error| format!("invalid URL {text:?}: {error}"))?;
        Self::try_from(url)
    }
}

impl fmt::Display for HttpsUrl {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl JsonSchema for HttpsUrl {
    fn schema_name() -> Cow<'static, str> {
        "HttpsUrl".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "An HTTPS URL, with no user, password or fragment.",
            "type": "string",
            "format": "uri",
            "pattern": "^https://[^@#/]+(/[^#]*)?$"
        })
    }
}

/// An asset of a tagged GitHub release.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GithubAsset {
    /// Repository as owner/name, such as Atmosphere-NX/Atmosphere.
    pub repo: RepoName,
    /// The release's exact tag, such as 1.12.3.
    pub tag: Tag,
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

/// A branch name.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(try_from = "String")]
pub struct Branch(String);

impl Branch {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Branch {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let name = |name: &str| {
            !name.is_empty()
                && name != "."
                && name != ".."
                && !name.chars().any(|c| c.is_control() || c.is_whitespace())
        };
        if text.split('/').all(name) {
            Ok(Self(text))
        } else {
            Err(format!("unsupported branch name {text:?}"))
        }
    }
}

impl JsonSchema for Branch {
    fn schema_name() -> Cow<'static, str> {
        "Branch".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "A branch the commit must be on, such as master.",
            "type": "string",
            "pattern": "^[^/\\s]+(/[^/\\s]+)*$"
        })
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
    fn floating_tags_are_refused() {
        assert!(Tag::try_from("latest".to_owned()).is_err());
        assert!(Tag::try_from("^1.12".to_owned()).is_err());
        assert!(Tag::try_from("v6.5.6".to_owned()).is_ok());
    }

    #[test]
    fn urls_are_https_without_credentials() {
        assert!(HttpsUrl::try_from("https://example.org/a.zip".to_owned()).is_ok());
        for bad in [
            "http://example.org/a",
            "https://user@example.org/a",
            "https://example.org/a#x",
            "file:///etc/passwd",
        ] {
            assert!(HttpsUrl::try_from(bad.to_owned()).is_err(), "{bad}");
        }
    }

    #[test]
    fn crlf_converts_every_line_end() {
        assert_eq!(Newline::Crlf.apply("a\nb\n"), b"a\r\nb\r\n");
        assert_eq!(Newline::Lf.apply("a\nb"), b"a\nb");
    }
}
