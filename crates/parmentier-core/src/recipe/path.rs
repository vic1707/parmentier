// SPDX-License-Identifier: 0BSD
//! Paths in the tree being built.
use std::{fmt, path::PathBuf};

use nnn::nnn;
use schemars::JsonSchema;
use serde::Deserialize;

/// A path in the tree, relative to its root, as a list of names. Names are
/// never empty, `.` or `..`, and hold no NUL, no `\` and no control
/// character. What else a name may hold depends on the filesystem profile.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TreePath(Vec<String>);

impl TreePath {
    /// Reads a path a recipe gives. A leading `/` means the root, and a
    /// trailing `/` is accepted.
    pub fn parse(text: impl AsRef<str>) -> Result<Self, String> {
        let text = text.as_ref();
        let trimmed = text.strip_prefix('/').unwrap_or(text);
        Self::parse_relative(trimmed).map_err(|reason| format!("{text:?} {reason}"))
    }

    /// Reads a path inside an archive or a hook: relative, `\` taken as `/`.
    /// A leading `/` or a drive letter is refused, so nothing leaves the tree.
    pub fn parse_member(name: &str) -> Result<Self, String> {
        let name = name.replace('\\', "/");
        if name.starts_with('/') {
            return Err(format!("{name:?} is an absolute path"));
        }
        let first = name.split('/').next().unwrap_or_default();
        if first.len() == 2 && first.ends_with(':') && first.as_bytes()[0].is_ascii_alphabetic() {
            return Err(format!("{name:?} starts with a drive letter"));
        }
        Self::parse_relative(&name).map_err(|reason| format!("{name:?} {reason}"))
    }

    /// Reads a file's path a recipe gives, as `parse` does. A trailing `/`
    /// would make it a folder, so it is refused.
    pub fn parse_file(text: String) -> Result<Self, String> {
        if text.ends_with('/') {
            return Err(format!("{text:?} is a folder: give a file's path"));
        }
        Self::parse(text)
    }

    /// Reads a file's path inside an archive, as a recipe gives it: as the
    /// archive lists it, so with no `\` and no trailing `/`.
    pub fn parse_member_file(text: String) -> Result<Self, String> {
        if text.contains('\\') {
            return Err(format!("{text:?} holds a \\: separate folders with /"));
        }
        if text.ends_with('/') {
            return Err(format!("{text:?} is a folder: `member` names one file"));
        }
        Self::parse_member(&text)
    }

    /// Reads a file's path below a package's folder, as a recipe gives it:
    /// without a leading `/`, and with no trailing `/`.
    pub fn parse_relative_file(text: String) -> Result<Self, String> {
        if text.starts_with('/') {
            return Err(format!(
                "{text:?} starts with /: give a path below the package's folder"
            ));
        }
        if text.ends_with('/') {
            return Err(format!("{text:?} is a folder: give a file's path"));
        }
        Self::parse_relative(&text).map_err(|reason| format!("{text:?} {reason}"))
    }

    fn parse_relative(text: &str) -> Result<Self, String> {
        let text = text.strip_suffix('/').unwrap_or(text);
        if text.is_empty() {
            return Ok(Self::default());
        }
        let parts: Vec<String> = text.split('/').map(str::to_owned).collect();
        for part in &parts {
            if matches!(part.as_str(), "" | "." | "..") {
                return Err("has an empty, . or .. name".to_owned());
            }
            if part.contains('\\') {
                return Err("holds a \\: separate folders with /".to_owned());
            }
            if part.chars().any(char::is_control) {
                return Err("holds a control character".to_owned());
            }
        }
        Ok(Self(parts))
    }

    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    pub fn names(&self) -> &[String] {
        &self.0
    }

    /// The last name, or nothing for the root.
    pub fn name(&self) -> Option<&str> {
        self.0.last().map(String::as_str)
    }

    /// `other` below this folder.
    #[must_use]
    pub fn join(&self, other: &TreePath) -> Self {
        let mut joined = self.clone();
        joined.0.extend(other.0.iter().cloned());
        joined
    }

    /// The folders holding this path, from the root's child down, without the
    /// path itself.
    pub fn parents(&self) -> impl Iterator<Item = TreePath> + '_ {
        (1..self.0.len()).map(|len| Self(self.0[..len].to_vec()))
    }

    /// The path below `root` on this machine.
    pub fn under(&self, root: &std::path::Path) -> PathBuf {
        self.0
            .iter()
            .fold(root.to_owned(), |path, name| path.join(name))
    }

    /// The path's first `count` names.
    #[must_use]
    pub fn prefix(&self, count: usize) -> Self {
        Self(self.0.iter().take(count).cloned().collect())
    }

    /// `name` in this folder. `name` must be a name that `parse` accepts.
    #[must_use]
    pub(crate) fn child(&self, name: &str) -> Self {
        let mut child = self.clone();
        child.0.push(name.to_owned());
        child
    }

    /// The path without its first `count` names.
    #[must_use]
    pub fn skip(&self, count: usize) -> Self {
        Self(self.0.iter().skip(count).cloned().collect())
    }

    /// The path below `prefix`, if it is below it.
    pub fn strip(&self, prefix: &TreePath) -> Option<Self> {
        self.0
            .starts_with(&prefix.0)
            .then(|| Self(self.0[prefix.0.len()..].to_vec()))
    }
}

impl fmt::Display for TreePath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "/{}", self.0.join("/"))
    }
}

/// A file's path in the tree, such as /bootloader/hekate_ipl.ini. A leading /
/// means the root. Names are never empty, . or ..
#[nnn(
    derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize<String>, JsonSchema, derive_more::Display),
    nnn_derive(TryFrom<String = TreePath::parse_file>, Deref),
    validators(
        predicate(with = |path: &TreePath| !path.is_root(), error_name = Root)
            => "the root is a folder: give a file's path",
    ),
    attrs(schemars(extend(
        "pattern" = "^/?[^/\\\\]+(/[^/\\\\]+)*$",
        "not" = {"pattern": "(^|/)\\.{1,2}(/|$)"}
    ))),
)]
pub struct FilePath(TreePath);

/// A file's path below a package's folder, such as boot.dol: no leading /.
/// Names are never empty, . or ..
#[nnn(
    derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize<String>, JsonSchema, derive_more::Display),
    nnn_derive(TryFrom<String = TreePath::parse_relative_file>, Deref),
    validators(
        predicate(with = |path: &TreePath| !path.is_root(), error_name = Root)
            => "give a file's path",
    ),
    attrs(
        display("{}", _0.names().join("/")),
        schemars(extend(
            "pattern" = "^[^/\\\\]+(/[^/\\\\]+)*$",
            "not" = {"pattern": "(^|/)\\.{1,2}(/|$)"}
        )),
    ),
)]
pub struct RelativePath(TreePath);

/// A folder in the tree, such as /switch/ or / for the root. Names are never
/// empty, . or ..
#[nnn(
    derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize<String>, JsonSchema, derive_more::Display),
    nnn_derive(TryFrom<String = TreePath::parse>, Deref),
    consts(pub ROOT = TreePath(Vec::new())),
    attrs(schemars(extend(
        "pattern" = "^/?([^/\\\\]+(/[^/\\\\]+)*/?)?$",
        "not" = {"pattern": "(^|/)\\.{1,2}(/|$)"}
    ))),
)]
pub struct DirPath(TreePath);

/// Compiles a [`CardGlob`]: `*` stays within a folder, and the case counts
/// unless `fold`.
pub(crate) fn card_glob(text: &str, fold: bool) -> Option<globset::Glob> {
    globset::GlobBuilder::new(text)
        .literal_separator(true)
        .case_insensitive(fold)
        .build()
        .ok()
}

fn is_card_glob(text: &str) -> bool {
    text.len() > 1
        && text.starts_with('/')
        && !text.contains('\\')
        && card_glob(text, false).is_some()
}

/// A glob over the card's paths, from its root, such as `/Nintendo` or
/// `/**/._*`. `*` stays within a folder; `**` crosses folders. A glob that
/// matches a folder covers everything in it.
#[nnn(
    derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, JsonSchema, derive_more::Display),
    nnn_derive(TryFrom, Deref),
    validators(
        predicate(with = |text: &String| is_card_glob(text), error_name = NotACardGlob)
            => "a card glob starts at the card's root, such as /Nintendo or /**/._*",
    ),
    attrs(schemars(extend("pattern" = "^/[^\\\\]+$"))),
)]
pub struct CardGlob(String);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_recipe_paths() {
        assert_eq!(TreePath::parse("/a/b/").unwrap().to_string(), "/a/b");
        assert!(TreePath::parse("/").unwrap().is_root());
        for bad in ["/a//b", "a/../b", "./a", "a\\b", "a/\u{7}"] {
            assert!(TreePath::parse(bad).is_err(), "{bad}");
        }
        assert!(FilePath::try_from("/".to_owned()).is_err());
        assert!(FilePath::try_from("/a/".to_owned()).is_err());
        assert!(FilePath::try_from("a".to_owned()).is_ok());
    }

    #[test]
    fn archive_names_stay_inside_the_tree() {
        assert_eq!(
            TreePath::parse_member("dir\\file").unwrap().to_string(),
            "/dir/file"
        );
        for bad in ["/etc/passwd", "../x", "a/../../x", "C:/x", "c:\\x", "a//b"] {
            assert!(TreePath::parse_member(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn parents_go_from_the_root_down() {
        let path = TreePath::parse("a/b/c").unwrap();
        let parents: Vec<String> = path.parents().map(|p| p.to_string()).collect();
        assert_eq!(parents, ["/a", "/a/b"]);
    }
}
