// SPDX-License-Identifier: 0BSD
//! Paths in the tree being built.
use std::{borrow::Cow, fmt, path::PathBuf};

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::Deserialize;

/// A path in the tree, relative to its root, as a list of names. Names are
/// never empty, `.` or `..`, and hold no NUL, no `\` and no control
/// character. What else a name may hold depends on the filesystem profile.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TreePath(Vec<String>);

impl TreePath {
    /// Reads a path a recipe gives. A leading `/` means the root, and a
    /// trailing `/` is accepted.
    pub fn parse(text: &str) -> Result<Self, String> {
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

/// A path that names a file: never the root.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(try_from = "String")]
pub struct FilePath(TreePath);

impl FilePath {
    pub fn path(&self) -> &TreePath {
        &self.0
    }
}

impl TryFrom<String> for FilePath {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let path = TreePath::parse(&text)?;
        if path.is_root() || text.ends_with('/') {
            return Err(format!("{text:?} is a folder: give the file's path"));
        }
        Ok(Self(path))
    }
}

impl fmt::Display for FilePath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl JsonSchema for FilePath {
    fn schema_name() -> Cow<'static, str> {
        "FilePath".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "A file's path in the tree, such as /bootloader/hekate_ipl.ini. A leading / means the root. Names are never empty, . or ..",
            "type": "string",
            "pattern": "^/?[^/\\\\]+(/[^/\\\\]+)*$",
            "not": {"pattern": "(^|/)\\.{1,2}(/|$)"}
        })
    }
}

/// A path that names a folder: the root (`/`) included.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(try_from = "String")]
pub struct DirPath(TreePath);

impl DirPath {
    pub fn path(&self) -> &TreePath {
        &self.0
    }
}

impl TryFrom<String> for DirPath {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        TreePath::parse(&text).map(Self)
    }
}

impl fmt::Display for DirPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl JsonSchema for DirPath {
    fn schema_name() -> Cow<'static, str> {
        "DirPath".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "A folder in the tree, such as /switch/ or / for the root. Names are never empty, . or ..",
            "type": "string",
            "pattern": "^/?([^/\\\\]+(/[^/\\\\]+)*/?)?$",
            "not": {"pattern": "(^|/)\\.{1,2}(/|$)"}
        })
    }
}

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
