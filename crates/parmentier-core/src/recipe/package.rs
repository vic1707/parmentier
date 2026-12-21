// SPDX-License-Identifier: 0BSD
//! Packages and their files: read as written, then checked into types that
//! only hold what makes sense.
use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use serde_saphyr::Spanned;

use super::{
    Collisions, Entries, Name, Pos,
    hook::Hook,
    op::{Extract, Folder},
    path::{DirPath, FilePath},
    source::{
        ArchivePath, Base64, FileSource, GithubAsset, GithubFile, HttpsUrl, LocalPath, Newline,
    },
};
use crate::{
    error::{Location, Result, recipe},
    hash::Sha256,
};

/// A named package: its main source, its extra files, and its hooks.
#[derive(Clone, Debug)]
pub struct Package {
    pub name: Name,
    pub pos: Pos,
    pub main: Option<Main>,
    pub files: Vec<FileEntry>,
    pub post: Option<Hook>,
    pub check: Option<Hook>,
    /// The collision policy for this package's files, when it is not the target's.
    pub collisions: Option<Collisions>,
}

/// The package's main source and where it goes.
#[derive(Clone, Debug)]
pub struct Main {
    pub pos: Pos,
    pub kind: MainKind,
}

#[derive(Clone, Debug)]
pub enum MainKind {
    /// An archive, placed by `unpack`, `extract` or `folder`.
    Archive {
        source: FileSource,
        op: ArchiveOp,
        transform: Option<Hook>,
    },
    /// One file, placed by `to`.
    File { file: File, to: FilePath },
}

/// How an archive's files are placed.
#[derive(Clone, Debug)]
pub enum ArchiveOp {
    Unpack(DirPath),
    Extract(Extract),
    Folder(Folder),
}

/// A file of a package's `files`, placed at its key.
#[derive(Clone, Debug)]
pub struct FileEntry {
    pub path: FilePath,
    pub pos: Pos,
    pub file: File,
}

/// One file: from a source (or one member of an archive source), or text.
#[derive(Clone, Debug)]
pub enum File {
    Source {
        source: FileSource,
        member: Option<ArchivePath>,
        transform: Option<Hook>,
    },
    Text {
        text: String,
        newline: Newline,
        sha256: Option<Sha256>,
        transform: Option<Hook>,
    },
}

impl File {
    pub fn transform(&self) -> Option<&Hook> {
        match self {
            Self::Source { transform, .. } | Self::Text { transform, .. } => transform.as_ref(),
        }
    }
}

const SOURCES: [&str; 7] = [
    "path",
    "url",
    "inline",
    "inline_xz",
    "text",
    "github",
    "github_file",
];
const PLACEMENTS: [&str; 4] = ["to", "unpack", "extract", "folder"];

/// The keys a source takes, as written.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSource {
    path: Option<Spanned<LocalPath>>,
    url: Option<Spanned<HttpsUrl>>,
    inline: Option<Spanned<Base64>>,
    inline_xz: Option<Spanned<Base64>>,
    text: Option<Spanned<String>>,
    github: Option<Spanned<GithubAsset>>,
    github_file: Option<Spanned<GithubFile>>,
    sha256: Option<Spanned<Sha256>>,
    member: Option<Spanned<ArchivePath>>,
    newline: Option<Spanned<Newline>>,
    transform: Option<Spanned<Hook>>,
}

/// A package as written: every key it may hold.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawPackage {
    path: Option<Spanned<LocalPath>>,
    url: Option<Spanned<HttpsUrl>>,
    inline: Option<Spanned<Base64>>,
    inline_xz: Option<Spanned<Base64>>,
    text: Option<Spanned<String>>,
    github: Option<Spanned<GithubAsset>>,
    github_file: Option<Spanned<GithubFile>>,
    sha256: Option<Spanned<Sha256>>,
    member: Option<Spanned<ArchivePath>>,
    newline: Option<Spanned<Newline>>,
    transform: Option<Spanned<Hook>>,
    to: Option<Spanned<FilePath>>,
    unpack: Option<Spanned<DirPath>>,
    extract: Option<Spanned<Extract>>,
    folder: Option<Spanned<Folder>>,
    files: Option<Spanned<Entries<FilePath, RawFile>>>,
    post: Option<Spanned<Hook>>,
    check: Option<Spanned<Hook>>,
    collisions: Option<Spanned<Collisions>>,
}

/// A `files` entry as written.
#[derive(Deserialize)]
#[serde(transparent)]
pub(crate) struct RawFile(RawSource);

fn pos<T>(spanned: &Spanned<T>) -> Pos {
    Pos::of(spanned)
}

/// A value and its place.
fn split<T>(spanned: Spanned<T>) -> (T, Pos) {
    let at = Pos::of(&spanned);
    (spanned.value, at)
}

/// What a source key gave, before it is checked.
enum Given {
    Source(Box<FileSource>, Pos),
    Text(String, Pos),
}

impl RawSource {
    /// The source keys present, by name and position.
    fn present(&self) -> Vec<(&'static str, Pos)> {
        let mut present = Vec::new();
        let mut add = |name, at: Option<Pos>| {
            if let Some(at) = at {
                present.push((name, at));
            }
        };
        add("path", self.path.as_ref().map(pos));
        add("url", self.url.as_ref().map(pos));
        add("inline", self.inline.as_ref().map(pos));
        add("inline_xz", self.inline_xz.as_ref().map(pos));
        add("text", self.text.as_ref().map(pos));
        add("github", self.github.as_ref().map(pos));
        add("github_file", self.github_file.as_ref().map(pos));
        present
    }

    /// The one source given, if any, checked against `sha256`.
    fn source(self, location: &Location) -> Result<Option<(Given, SourceExtras)>> {
        let at = location;
        let present = self.present();
        if let [(first, _), (second, second_at), ..] = present.as_slice() {
            return Err(recipe(format!(
                "give only one source: both `{first}` and `{second}` are given"
            ))
            .at(&second_at.on(at)));
        }
        let sha256 = self.sha256.map(split);
        let extras = SourceExtras {
            member: self.member.map(split),
            newline: self.newline.map(split),
            transform: self.transform.map(|spanned| spanned.value),
        };
        let given_sha = sha256.as_ref().map(|(sha, _)| *sha);
        let given = if let Some(spanned) = self.path {
            let at = pos(&spanned);
            Given::Source(
                Box::new(FileSource::Path {
                    path: spanned.value,
                    sha256: given_sha,
                }),
                at,
            )
        } else if let Some(spanned) = self.url {
            let at = pos(&spanned);
            let Some(sha256) = given_sha else {
                return Err(recipe(
                    "a url needs its sha256: nothing else vouches for what it downloads",
                )
                .at(&at.on(location)));
            };
            Given::Source(
                Box::new(FileSource::Url {
                    url: spanned.value,
                    sha256,
                }),
                at,
            )
        } else if let Some(spanned) = self.inline {
            let at = pos(&spanned);
            Given::Source(
                Box::new(FileSource::Inline {
                    bytes: spanned.value.0,
                    sha256: given_sha,
                }),
                at,
            )
        } else if let Some(spanned) = self.inline_xz {
            let at = pos(&spanned);
            Given::Source(
                Box::new(FileSource::InlineXz {
                    compressed: spanned.value.0,
                    sha256: given_sha,
                }),
                at,
            )
        } else if let Some(spanned) = self.github {
            let at = pos(&spanned);
            Given::Source(
                Box::new(FileSource::Github {
                    asset: spanned.value,
                    sha256: given_sha,
                }),
                at,
            )
        } else if let Some(spanned) = self.github_file {
            let at = pos(&spanned);
            Given::Source(
                Box::new(FileSource::GithubFile {
                    file: spanned.value,
                    sha256: given_sha,
                }),
                at,
            )
        } else if let Some(spanned) = self.text {
            let at = pos(&spanned);
            Given::Text(spanned.value, at)
        } else {
            for (key, given) in [
                ("sha256", sha256.as_ref().map(|(_, at)| *at)),
                ("member", extras.member.as_ref().map(|(_, at)| *at)),
                ("newline", extras.newline.as_ref().map(|(_, at)| *at)),
            ] {
                if let Some(given) = given {
                    return Err(recipe(format!("`{key}` needs a source")).at(&given.on(at)));
                }
            }
            if extras.transform.is_some() {
                return Err(recipe("`transform` needs a source").at(at));
            }
            return Ok(None);
        };
        Ok(Some((given, extras)))
    }
}

/// The keys that qualify a source.
struct SourceExtras {
    member: Option<(ArchivePath, Pos)>,
    newline: Option<(Newline, Pos)>,
    transform: Option<Hook>,
}

/// Turns a source and its extras into a `File`, placed whole or as a member.
fn file(given: Given, extras: SourceExtras, sha256: Option<Sha256>, at: &Location) -> Result<File> {
    match given {
        Given::Text(text, _) => {
            if let Some((_, member_at)) = extras.member {
                return Err(
                    recipe("a `text` source is not an archive: it takes no `member`")
                        .at(&member_at.on(at)),
                );
            }
            Ok(File::Text {
                text,
                newline: extras.newline.map(|(newline, _)| newline).unwrap_or_default(),
                sha256,
                transform: extras.transform,
            })
        }
        Given::Source(source, _) => {
            if let Some((_, newline_at)) = extras.newline {
                return Err(
                    recipe("`newline` only applies to a `text` source").at(&newline_at.on(at)),
                );
            }
            Ok(File::Source {
                source: *source,
                member: extras.member.map(|(member, _)| member),
                transform: extras.transform,
            })
        }
    }
}

impl RawPackage {
    fn split(self) -> (RawSource, RawPlacement, RawRest) {
        (
            RawSource {
                path: self.path,
                url: self.url,
                inline: self.inline,
                inline_xz: self.inline_xz,
                text: self.text,
                github: self.github,
                github_file: self.github_file,
                sha256: self.sha256,
                member: self.member,
                newline: self.newline,
                transform: self.transform,
            },
            RawPlacement {
                to: self.to,
                unpack: self.unpack,
                extract: self.extract,
                folder: self.folder,
            },
            RawRest {
                files: self.files,
                post: self.post,
                check: self.check,
                collisions: self.collisions,
            },
        )
    }

    /// Checks the package's keys together.
    pub(crate) fn into_package(self, name: Name, at_pos: Pos, at: &Location) -> Result<Package> {
        let (source, placement, rest) = self.split();
        let sha256 = source.sha256.as_ref().map(|spanned| spanned.value);
        let main = match source.source(at)? {
            None => {
                if let Some((key, key_at)) = placement.present().first() {
                    return Err(recipe(format!(
                        "`{key}` places the package's main source, but none is given"
                    ))
                    .at(&key_at.on(at)));
                }
                None
            }
            Some((given, extras)) => Some(main(given, extras, sha256, placement, at)?),
        };
        let files = match rest.files {
            None => Vec::new(),
            Some(files) => {
                if files.value.0.is_empty() {
                    return Err(recipe("`files` is empty").at(&pos(&files).on(at)));
                }
                let mut entries = Vec::new();
                for entry in files.value.0 {
                    let entry_at = entry.pos.on(at).file(&entry.key);
                    let raw = entry.value.0;
                    let sha256 = raw.sha256.as_ref().map(|spanned| spanned.value);
                    let Some((given, extras)) = raw.source(&entry_at)? else {
                        return Err(recipe("the file needs a source").at(&entry_at));
                    };
                    entries.push(FileEntry {
                        path: entry.key,
                        pos: entry.pos,
                        file: file(given, extras, sha256, &entry_at)?,
                    });
                }
                entries
            }
        };
        if main.is_none() && files.is_empty() && rest.post.is_none() && rest.check.is_none() {
            return Err(recipe(
                "the package does nothing: give a source, `files`, `post` or `check`",
            )
            .at(at));
        }
        Ok(Package {
            name,
            pos: at_pos,
            main,
            files,
            post: rest.post.map(|spanned| spanned.value),
            check: rest.check.map(|spanned| spanned.value),
            collisions: rest.collisions.map(|spanned| spanned.value),
        })
    }
}

struct RawPlacement {
    to: Option<Spanned<FilePath>>,
    unpack: Option<Spanned<DirPath>>,
    extract: Option<Spanned<Extract>>,
    folder: Option<Spanned<Folder>>,
}

impl RawPlacement {
    fn present(&self) -> Vec<(&'static str, Pos)> {
        [
            ("to", self.to.as_ref().map(pos)),
            ("unpack", self.unpack.as_ref().map(pos)),
            ("extract", self.extract.as_ref().map(pos)),
            ("folder", self.folder.as_ref().map(pos)),
        ]
        .into_iter()
        .filter_map(|(key, at)| at.map(|at| (key, at)))
        .collect()
    }
}

struct RawRest {
    files: Option<Spanned<Entries<FilePath, RawFile>>>,
    post: Option<Spanned<Hook>>,
    check: Option<Spanned<Hook>>,
    collisions: Option<Spanned<Collisions>>,
}

/// The package's main source and its one placement.
fn main(
    given: Given,
    extras: SourceExtras,
    sha256: Option<Sha256>,
    placement: RawPlacement,
    at: &Location,
) -> Result<Main> {
    let source_pos = match &given {
        Given::Source(_, at) | Given::Text(_, at) => *at,
    };
    let present = placement.present();
    let placement_key = match present.as_slice() {
        [] => {
            return Err(recipe(
                "give the main source's placement: `to`, `unpack`, `extract` or `folder`",
            )
            .at(&source_pos.on(at)));
        }
        [(key, _)] => *key,
        [(first, _), (second, second_at), ..] => {
            return Err(recipe(format!(
                "give only one placement: both `{first}` and `{second}` are given"
            ))
            .at(&second_at.on(at)));
        }
    };
    let is_text = matches!(given, Given::Text(..));
    let member_at = extras.member.as_ref().map(|(_, at)| *at);
    let kind = match (placement_key, placement) {
        (
            "to",
            RawPlacement {
                to: Some(to), ..
            },
        ) => MainKind::File {
            file: file(given, extras, sha256, at)?,
            to: to.value,
        },
        (key, placement) => {
            if is_text {
                return Err(recipe(format!(
                    "a `text` source is not an archive: use `to`, not `{key}`"
                ))
                .at(&source_pos.on(at)));
            }
            if let Some(member_at) = member_at {
                return Err(recipe(format!(
                    "`member` picks one file: place it with `to`, not `{key}`"
                ))
                .at(&member_at.on(at)));
            }
            if let Some((_, newline_at)) = extras.newline {
                return Err(
                    recipe("`newline` only applies to a `text` source").at(&newline_at.on(at)),
                );
            }
            let Given::Source(source, _) = given else {
                return Err(recipe("a `text` source is not an archive").at(at));
            };
            let op = if let Some(unpack) = placement.unpack {
                ArchiveOp::Unpack(unpack.value)
            } else if let Some(extract) = placement.extract {
                ArchiveOp::Extract(extract.value)
            } else if let Some(folder) = placement.folder {
                ArchiveOp::Folder(folder.value)
            } else {
                return Err(recipe("the placement is missing").at(at));
            };
            MainKind::Archive {
                source: *source,
                op,
                transform: extras.transform,
            }
        }
    };
    Ok(Main {
        pos: source_pos,
        kind,
    })
}

/// The schema of one source key's value.
fn source_properties(generator: &mut SchemaGenerator) -> Map<String, Value> {
    let mut properties = Map::new();
    let mut add = |key: &str, schema: Schema, description: &str| {
        let mut schema = schema.to_value();
        if let Some(object) = schema.as_object_mut() {
            // A $ref carries its own description; ours goes beside it.
            object.insert("description".into(), description.into());
        }
        properties.insert(key.to_owned(), schema);
    };
    add(
        "path",
        generator.subschema_for::<LocalPath>(),
        "A local file, relative to the recipe's folder. sha256 is optional.",
    );
    add(
        "url",
        generator.subschema_for::<HttpsUrl>(),
        "An HTTPS download. sha256 is required.",
    );
    add(
        "inline",
        generator.subschema_for::<Base64>(),
        "The file itself, base64-encoded. sha256 is optional.",
    );
    add(
        "inline_xz",
        generator.subschema_for::<Base64>(),
        "The file xz-compressed, then base64-encoded (xz -c FILE | base64). sha256, optional, is the decompressed file's.",
    );
    add(
        "text",
        json_schema!({"type": "string"}),
        "UTF-8 text. YAML's |, |- and |+ choose its trailing newlines. sha256, optional, covers the final bytes.",
    );
    add(
        "github",
        generator.subschema_for::<GithubAsset>(),
        "An asset of a tagged GitHub release. sha256 is required when the release publishes no digest.",
    );
    add(
        "github_file",
        generator.subschema_for::<GithubFile>(),
        "A file of a GitHub repository at a commit, checked against the commit. sha256 is optional.",
    );
    add(
        "sha256",
        generator.subschema_for::<Sha256>(),
        "SHA-256 of the exact file (of the archive, with member), checked when given.",
    );
    add(
        "member",
        generator.subschema_for::<ArchivePath>(),
        "The one file to take from the archive the source names, by its path in the archive. Place it with `to`.",
    );
    add(
        "newline",
        generator.subschema_for::<Newline>(),
        "How a text source's lines end: lf (default) or crlf.",
    );
    add(
        "transform",
        generator.subschema_for::<Hook>(),
        "A Luau hook run on the file once it is fetched and checked.",
    );
    properties
}

fn required(key: &str) -> Value {
    json!({"required": [key]})
}

/// Rules between source keys, shared by packages and files.
fn source_rules(properties: &[&str]) -> Map<String, Value> {
    let mut dependent = Map::new();
    // One source at most.
    for source in SOURCES {
        let others: Map<String, Value> = SOURCES
            .iter()
            .filter(|other| **other != source)
            .map(|other| ((*other).to_owned(), Value::Bool(false)))
            .collect();
        dependent.insert(source.to_owned(), json!({"properties": others}));
    }
    // Keys that need a source.
    let any_source: Vec<Value> = SOURCES.iter().map(|source| required(source)).collect();
    for key in ["sha256", "member", "transform"] {
        dependent.insert(key.to_owned(), json!({"anyOf": any_source}));
    }
    // A text source: no member, nothing but `to`.
    let mut no_archive: Map<String, Value> = Map::new();
    no_archive.insert("member".into(), Value::Bool(false));
    for key in ["unpack", "extract", "folder"] {
        if properties.contains(&key) {
            no_archive.insert(key.into(), Value::Bool(false));
        }
    }
    dependent.insert("text".into(), json!({"properties": no_archive}));
    // `newline` only with text; `url` only with sha256.
    dependent.insert("newline".into(), required("text"));
    let url = dependent.get("url").cloned().unwrap_or(json!({}));
    dependent.insert("url".into(), json!({"allOf": [url, required("sha256")]}));
    dependent
}

impl JsonSchema for RawPackage {
    fn schema_name() -> Cow<'static, str> {
        "Package".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let mut properties = source_properties(generator);
        let mut add = |key: &str, mut schema: Value, description: &str| {
            if let Some(object) = schema.as_object_mut() {
                object.insert("description".into(), description.into());
            }
            properties.insert(key.to_owned(), schema);
        };
        add(
            "to",
            generator.subschema_for::<FilePath>().to_value(),
            "Copy the main source (or its member) to this file.",
        );
        add(
            "unpack",
            generator.subschema_for::<DirPath>().to_value(),
            "Unpack the whole archive (zip or RAR) into this folder; / for the root.",
        );
        add(
            "extract",
            generator.subschema_for::<Extract>().to_value(),
            "Place the archive's files chosen by globs.",
        );
        add(
            "folder",
            generator.subschema_for::<Folder>().to_value(),
            "Place one folder of the archive, chosen by a glob.",
        );
        add(
            "files",
            json!({
                "type": "object",
                "minProperties": 1,
                "propertyNames": generator.subschema_for::<FilePath>().to_value(),
                "additionalProperties": generator.subschema_for::<RawFile>().to_value()
            }),
            "More files the package owns, by the path each is placed at.",
        );
        add(
            "post",
            generator.subschema_for::<Hook>().to_value(),
            "A Luau hook run once every package is placed.",
        );
        add(
            "check",
            generator.subschema_for::<Hook>().to_value(),
            "A read-only Luau hook run last; error(msg) stops the build.",
        );
        add(
            "collisions",
            generator.subschema_for::<Collisions>().to_value(),
            "The collision policy for this package's files, instead of the target's.",
        );
        let keys: Vec<&str> = properties.keys().map(String::as_str).collect();
        let mut dependent = source_rules(&keys);
        // Exactly one placement with a source; none without one.
        let one_placement: Vec<Value> = PLACEMENTS.iter().map(|key| required(key)).collect();
        for source in SOURCES {
            if let Some(rule) = dependent.get_mut(source) {
                *rule = json!({"allOf": [rule.clone(), {"oneOf": one_placement}]});
            }
        }
        let any_source: Vec<Value> = SOURCES.iter().map(|source| required(source)).collect();
        for key in PLACEMENTS {
            dependent.insert(key.into(), json!({"anyOf": any_source}));
        }
        // `member` picks one file: it is placed with `to`.
        dependent.insert(
            "member".into(),
            json!({"allOf": [{"anyOf": any_source}, required("to")]}),
        );
        let mut useful: Vec<Value> = SOURCES.iter().map(|source| required(source)).collect();
        useful.extend(["files", "post", "check"].map(required));
        json_schema!({
            "description": "A package: a main source and its placement, extra files, and hooks. Packages are placed in the order written.",
            "type": "object",
            "properties": properties,
            "additionalProperties": false,
            "dependentSchemas": dependent,
            "anyOf": useful
        })
    }
}

impl JsonSchema for RawFile {
    fn schema_name() -> Cow<'static, str> {
        "File".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let properties = source_properties(generator);
        let keys: Vec<&str> = properties.keys().map(String::as_str).collect();
        let dependent = source_rules(&keys);
        let one_source: Vec<Value> = SOURCES.iter().map(|source| required(source)).collect();
        json_schema!({
            "description": "A file of a package, placed at its key: a source, or one member of an archive source.",
            "type": "object",
            "properties": properties,
            "additionalProperties": false,
            "dependentSchemas": dependent,
            "oneOf": one_source
        })
    }
}
