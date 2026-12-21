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

/// Bytes written in the recipe as base64. Whitespace is ignored.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(try_from = "String")]
#[schemars(with = "String", extend("contentEncoding" = "base64"))]
pub struct Base64(pub Vec<u8>);

impl TryFrom<String> for Base64 {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let compact: String = text.split_ascii_whitespace().collect();
        STANDARD
            .decode(compact)
            .map(Self)
            .map_err(|error| format!("invalid base64: {error}"))
    }
}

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

/// The release's exact tag, such as v6.5.6: letters, digits, `.`, `_`, `+`
/// and `-`, so it goes into a URL as is. Floating tags wait for the lockfile.
#[nnn(
    derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, JsonSchema, derive_more::Display),
    nnn_derive(TryFrom, Deref),
    validators(
        predicate(with = |tag: &String| tag != "latest", error_name = Latest)
            => "`latest` would change under the recipe: give the release's tag",
        predicate(with = plain, error_name = NotPlain)
            => "a release tag holds letters, digits, ., _, + and -: give one exact tag, not a range",
    ),
    attrs(schemars(extend("pattern" = "^[A-Za-z0-9._+-]+$", "not" = {"enum": [".", "..", "latest"]}))),
)]
pub struct Tag(String);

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

/// A file on the building machine, relative to the recipe's folder.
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

/// A file's path inside the archive, as the archive lists it, such as
/// uneoboot.dol or apps/x/boot.dol. It is read as a tree path, so it can
/// never leave the tree.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, JsonSchema)]
#[serde(try_from = "String")]
#[schemars(with = "String", extend(
    "pattern" = "^[^/\\\\]+(/[^/\\\\]+)*$",
    "not" = {"pattern": "(^|/)\\.{1,2}(/|$)|^[A-Za-z]:"}
))]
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

/// The commit's full 40-digit hash: a branch, tag or short hash could move.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, JsonSchema)]
#[serde(try_from = "String")]
#[schemars(with = "String", extend("pattern" = "^[0-9a-fA-F]{40}$"))]
pub struct Commit(pub [u8; 20]);

impl TryFrom<String> for Commit {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let mut hash = [0; 20];
        hex::decode_to_slice(&text, &mut hash).map_err(|_| {
            format!(
                "a commit is its full 40-digit hash, not {text:?}: a branch, tag or short hash could move"
            )
        })?;
        Ok(Self(hash))
    }
}

impl fmt::Display for Commit {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&hex::encode(self.0))
    }
}

fn is_plain_https(url: &Url) -> bool {
    url.scheme() == "https"
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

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
    fn crlf_converts_every_line_end() {
        assert_eq!(Newline::Crlf.apply("a\nb\n"), b"a\r\nb\r\n");
        assert_eq!(Newline::Lf.apply("a\nb"), b"a\nb");
    }
}
