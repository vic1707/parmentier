// SPDX-License-Identifier: 0BSD
//! Packages, their sources and placements, as the recipe writes them. Each
//! variant takes only the keys that make sense for it, so a recipe that
//! reads is one that makes sense.
use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, de::DeserializeOwned};

use super::{
    Collisions, Entries,
    hook::Hook,
    keyed::{self, Implicit, Known, KnownKeys, NoKeys, One, Tagged},
    op::{Extract, Folder},
    path::{DirPath, FilePath},
    source::{
        ArchivePath, Base64, DownloadUrl, DriveId, GithubAsset, GithubFile, GithubTree, LocalPath,
        Newline,
    },
};
use crate::hash::Sha256;

/// A package: a main source and its placement, extra files, and hooks.
/// Packages are placed in the order written. Keys of your own, which
/// parmentier ignores, start with `x-`, such as the version a package holds.
// A Generator's packages take another main source `M`, keys of their own
// `E`, and `files` keyed by `F`. The schema names the package after `E`.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(bound(
    deserialize = "M: Tagged + Known, E: DeserializeOwned, F: DeserializeOwned + Ord + Clone + fmt::Display"
))]
#[schemars(
    rename = "{E}",
    extend(
    "patternProperties" = {"^x-": true},
    "unevaluatedProperties" = false,
    // It does something: see `does_something`.
    "allOf" = [{"anyOf": [
        {"required": ["path"]}, {"required": ["url"]}, {"required": ["inline"]},
        {"required": ["inline_b64"]}, {"required": ["inline_xz"]}, {"required": ["github"]},
        {"required": ["github_file"]}, {"required": ["google_drive"]}, {"required": ["github_tree"]}, {"required": ["files"]}, {"required": ["post"]},
        {"required": ["check"]}
    ]}]
    )
)]
pub struct Package<M = Main, E = NoKeys, F = FilePath> {
    /// Refuses unknown keys. First, so a typo is named before the source is
    /// read.
    #[serde(flatten)]
    #[schemars(skip)]
    _keys: KnownKeys<(M, E)>,
    /// The main source, its options and its placement.
    #[serde(flatten)]
    pub main: Implicit<M>,
    /// The keys a Generator adds.
    #[serde(flatten)]
    pub keys: E,
    /// More files the package owns, by the path each is placed at.
    pub files: Option<Entries<F, One<Source>>>,
    /// A Luau hook run once every package is placed.
    pub post: Option<Hook>,
    /// A read-only Luau hook run last; error(msg) stops the build.
    pub check: Option<Hook>,
    /// The collision policy for this package's files, instead of the target's.
    pub collisions: Option<Collisions>,
    /// Your version of the package, such as 1.1.5, which `parm diff` and
    /// `parm sync` show.
    #[serde(rename = "x-version")]
    pub version: Option<PackageVersion>,
}

/// A package's version as written: text, or a number such as 2.1.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(untagged, expecting = "a version, such as 1.1.5")]
pub enum PackageVersion {
    Text(String),
    Number(serde_json::Number),
}

impl std::fmt::Display for PackageVersion {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Text(text) => formatter.write_str(text),
            Self::Number(number) => write!(formatter, "{number}"),
        }
    }
}

impl<M, E, F> Package<M, E, F> {
    /// Whether the package places or runs anything.
    pub fn does_something(&self) -> bool {
        self.main.0.is_some() || self.files.is_some() || self.post.is_some() || self.check.is_some()
    }
}

/// The sources of a `files` entry: one file each.
const FILE_SOURCES: &[&str] = &[
    "path",
    "url",
    "inline",
    "inline_b64",
    "inline_xz",
    "github",
    "github_file",
    "google_drive",
];

/// A main source's: a `files` entry's, and `github_tree`.
const SOURCES: &[&str] = &[
    "path",
    "url",
    "inline",
    "inline_b64",
    "inline_xz",
    "github",
    "github_file",
    "google_drive",
    "github_tree",
];

/// A package's main source, with its options and its placement.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
#[schemars(untagged, transform = keyed::flattened)]
pub enum Main {
    /// A local file, relative to the recipe's folder. With a trailing /, a
    /// folder, placed as an archive is: every file it holds.
    Path {
        path: LocalPath,
        /// Checked when given.
        sha256: Option<Sha256>,
        /// A Luau hook run on the file once it is fetched and checked.
        transform: Option<Hook>,
        #[serde(flatten)]
        placement: One<Placement>,
    },
    /// A download over HTTPS, or plain HTTP where a server offers nothing
    /// else. Nothing but its SHA-256 vouches for it.
    Url {
        url: DownloadUrl,
        sha256: Sha256,
        transform: Option<Hook>,
        #[serde(flatten)]
        placement: One<Placement>,
    },
    /// UTF-8 text. YAML's |, |- and |+ choose its trailing newlines. Text is
    /// never an archive: it only goes `to` a file.
    Inline {
        inline: String,
        /// How the text's lines end: lf (default) or crlf.
        #[serde(default)]
        newline: Newline,
        transform: Option<Hook>,
        to: FilePath,
    },
    /// The file itself, base64-encoded.
    InlineB64 {
        inline_b64: Base64,
        transform: Option<Hook>,
        #[serde(flatten)]
        placement: One<Placement>,
    },
    /// The file xz-compressed, then base64-encoded (xz -c FILE | base64).
    InlineXz {
        inline_xz: Base64,
        transform: Option<Hook>,
        #[serde(flatten)]
        placement: One<Placement>,
    },
    /// An asset of a tagged GitHub release. sha256 is required when the
    /// release publishes no digest, and to build offline.
    Github {
        github: GithubAsset,
        sha256: Option<Sha256>,
        transform: Option<Hook>,
        #[serde(flatten)]
        placement: One<Placement>,
    },
    /// A file of a GitHub repository at a commit, checked against the commit.
    GithubFile {
        github_file: GithubFile,
        sha256: Option<Sha256>,
        transform: Option<Hook>,
        #[serde(flatten)]
        placement: One<Placement>,
    },
    /// A file shared on Google Drive, which nothing but its SHA-256 vouches for.
    GoogleDrive {
        google_drive: DriveId,
        sha256: Sha256,
        transform: Option<Hook>,
        #[serde(flatten)]
        placement: One<Placement>,
    },
    /// The files of a GitHub repository at a commit that a glob matches,
    /// placed as an archive's: each is checked against the commit.
    GithubTree {
        github_tree: GithubTree,
        transform: Option<Hook>,
        #[serde(flatten)]
        placement: One<Placement>,
    },
}

impl Tagged for Main {
    const WHAT: &'static str = "source";
    const TAGS: &'static [&'static str] = SOURCES;
    const KEYS: &'static [&'static str] = &[
        "path",
        "url",
        "inline",
        "inline_b64",
        "inline_xz",
        "github",
        "github_file",
        "google_drive",
        "github_tree",
        "sha256",
        "newline",
        "transform",
        "to",
        "member",
        "unpack",
        "extract",
        "folder",
    ];
}

impl Known for Main {
    fn knows(key: &str) -> bool {
        <Self as Tagged>::KEYS.contains(&key)
    }
}

impl Main {
    pub fn transform(&self) -> Option<&Hook> {
        match self {
            Self::Path { transform, .. }
            | Self::Url { transform, .. }
            | Self::Inline { transform, .. }
            | Self::InlineB64 { transform, .. }
            | Self::InlineXz { transform, .. }
            | Self::Github { transform, .. }
            | Self::GithubFile { transform, .. }
            | Self::GoogleDrive { transform, .. }
            | Self::GithubTree { transform, .. } => transform.as_ref(),
        }
    }
}

/// Where a package's main source goes.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
#[schemars(untagged, transform = keyed::flattened)]
pub enum Placement {
    /// Copy the file, or one `member` of the archive, to this path.
    To {
        to: FilePath,
        /// The one file to take from the archive, by its path in the archive.
        member: Option<ArchivePath>,
    },
    /// Unpack the whole archive (zip, RAR or 7z) into this folder; / for the root.
    Unpack { unpack: DirPath },
    /// Place the archive's files chosen by globs.
    Extract { extract: Extract },
    /// Place one folder of the archive, chosen by a glob.
    Folder { folder: Folder },
}

impl Tagged for Placement {
    const WHAT: &'static str = "placement";
    const TAGS: &'static [&'static str] = &["to", "unpack", "extract", "folder"];
    const KEYS: &'static [&'static str] = &["to", "member", "unpack", "extract", "folder"];
}

/// A file of a package's `files`, placed at its key: a source, or one
/// `member` of an archive source.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
#[schemars(untagged)]
pub enum Source {
    /// A local file, relative to the recipe's folder.
    Path {
        path: LocalPath,
        sha256: Option<Sha256>,
        member: Option<ArchivePath>,
        transform: Option<Hook>,
    },
    /// A download over HTTPS, or plain HTTP where a server offers nothing
    /// else. Nothing but its SHA-256 vouches for it.
    Url {
        url: DownloadUrl,
        sha256: Sha256,
        member: Option<ArchivePath>,
        transform: Option<Hook>,
    },
    /// UTF-8 text. YAML's |, |- and |+ choose its trailing newlines.
    Inline {
        inline: String,
        #[serde(default)]
        newline: Newline,
        transform: Option<Hook>,
    },
    /// The file itself, base64-encoded.
    InlineB64 {
        inline_b64: Base64,
        member: Option<ArchivePath>,
        transform: Option<Hook>,
    },
    /// The file xz-compressed, then base64-encoded (xz -c FILE | base64).
    InlineXz {
        inline_xz: Base64,
        member: Option<ArchivePath>,
        transform: Option<Hook>,
    },
    /// An asset of a tagged GitHub release.
    Github {
        github: GithubAsset,
        sha256: Option<Sha256>,
        member: Option<ArchivePath>,
        transform: Option<Hook>,
    },
    /// A file of a GitHub repository at a commit, checked against the commit.
    GithubFile {
        github_file: GithubFile,
        sha256: Option<Sha256>,
        member: Option<ArchivePath>,
        transform: Option<Hook>,
    },
    /// A file shared on Google Drive, which nothing but its SHA-256 vouches for.
    GoogleDrive {
        google_drive: DriveId,
        sha256: Sha256,
        member: Option<ArchivePath>,
        transform: Option<Hook>,
    },
}

impl Tagged for Source {
    const WHAT: &'static str = "source";
    const TAGS: &'static [&'static str] = FILE_SOURCES;
    const KEYS: &'static [&'static str] = &[
        "path",
        "url",
        "inline",
        "inline_b64",
        "inline_xz",
        "github",
        "github_file",
        "google_drive",
        "sha256",
        "newline",
        "member",
        "transform",
    ];
}

impl Source {
    pub fn transform(&self) -> Option<&Hook> {
        match self {
            Self::Path { transform, .. }
            | Self::Url { transform, .. }
            | Self::Inline { transform, .. }
            | Self::InlineB64 { transform, .. }
            | Self::InlineXz { transform, .. }
            | Self::Github { transform, .. }
            | Self::GithubFile { transform, .. }
            | Self::GoogleDrive { transform, .. } => transform.as_ref(),
        }
    }
}

/// A source a Generator places with its own rule, such as an app's archive:
/// any source but inline text, without a placement.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
#[schemars(untagged, transform = keyed::flattened)]
pub enum Archive {
    /// A local file, relative to the recipe's folder. With a trailing /, a
    /// folder, placed as an archive is: every file it holds.
    Path {
        path: LocalPath,
        /// Checked when given.
        sha256: Option<Sha256>,
        /// A Luau hook run on the archive's listing.
        transform: Option<Hook>,
    },
    /// A download over HTTPS, or plain HTTP where a server offers nothing
    /// else. Nothing but its SHA-256 vouches for it.
    Url {
        url: DownloadUrl,
        sha256: Sha256,
        transform: Option<Hook>,
    },
    /// The file itself, base64-encoded.
    InlineB64 {
        inline_b64: Base64,
        transform: Option<Hook>,
    },
    /// The file xz-compressed, then base64-encoded (xz -c FILE | base64).
    InlineXz {
        inline_xz: Base64,
        transform: Option<Hook>,
    },
    /// An asset of a tagged GitHub release.
    Github {
        github: GithubAsset,
        sha256: Option<Sha256>,
        transform: Option<Hook>,
    },
    /// A file of a GitHub repository at a commit, checked against the commit.
    GithubFile {
        github_file: GithubFile,
        sha256: Option<Sha256>,
        transform: Option<Hook>,
    },
    /// A file shared on Google Drive, which nothing but its SHA-256 vouches for.
    GoogleDrive {
        google_drive: DriveId,
        sha256: Sha256,
        transform: Option<Hook>,
    },
    /// The files of a GitHub repository at a commit that a glob matches.
    GithubTree {
        github_tree: GithubTree,
        transform: Option<Hook>,
    },
}

impl Tagged for Archive {
    const WHAT: &'static str = "source";
    const TAGS: &'static [&'static str] = &[
        "path",
        "url",
        "inline_b64",
        "inline_xz",
        "github",
        "github_file",
        "google_drive",
        "github_tree",
    ];
    const KEYS: &'static [&'static str] = &[
        "path",
        "url",
        "inline_b64",
        "inline_xz",
        "github",
        "github_file",
        "google_drive",
        "github_tree",
        "sha256",
        "transform",
    ];
}

impl Known for Archive {
    fn knows(key: &str) -> bool {
        <Self as Tagged>::KEYS.contains(&key)
    }
}

impl Archive {
    pub fn transform(&self) -> Option<&Hook> {
        match self {
            Self::Path { transform, .. }
            | Self::Url { transform, .. }
            | Self::InlineB64 { transform, .. }
            | Self::InlineXz { transform, .. }
            | Self::Github { transform, .. }
            | Self::GithubFile { transform, .. }
            | Self::GoogleDrive { transform, .. }
            | Self::GithubTree { transform, .. } => transform.as_ref(),
        }
    }
}
