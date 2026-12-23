// SPDX-License-Identifier: 0BSD
//! Errors, each with the place in the recipe it comes from.
use std::{fmt, io, path::PathBuf};

use crate::hash::Sha256;

/// Where in the recipe something comes from. Every part is optional: an error
/// names as much as is known.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Location {
    pub target: Option<String>,
    /// The part of the target holding the package.
    pub part: Option<String>,
    /// The target key holding the package, when it is not `packages`.
    pub key: Option<String>,
    pub package: Option<String>,
    /// The path a `files` entry is placed at.
    pub file: Option<String>,
    pub line: Option<u64>,
    pub column: Option<u64>,
}

impl Location {
    /// A place in the recipe's text, with nothing else known.
    pub fn line(line: u64, column: u64) -> Self {
        Self {
            line: Some(line),
            column: Some(column),
            ..Self::default()
        }
    }

    pub fn target(mut self, target: impl fmt::Display) -> Self {
        self.target = Some(target.to_string());
        self
    }

    pub fn part(mut self, part: impl fmt::Display) -> Self {
        self.part = Some(part.to_string());
        self
    }

    /// The Generator's key holding the package.
    pub fn key(mut self, key: impl fmt::Display) -> Self {
        self.key = Some(key.to_string());
        self
    }

    pub fn package(mut self, package: impl fmt::Display) -> Self {
        self.package = Some(package.to_string());
        self
    }

    pub fn file(mut self, file: impl fmt::Display) -> Self {
        self.file = Some(file.to_string());
        self
    }

    /// The same place, at another line.
    pub fn at_line(mut self, line: u64, column: u64) -> Self {
        self.line = Some(line);
        self.column = Some(column);
        self
    }

    /// Fills what this location lacks from `outer`.
    fn merge(&mut self, outer: &Location) {
        let fill = |mine: &mut Option<String>, theirs: &Option<String>| {
            if mine.is_none() {
                mine.clone_from(theirs);
            }
        };
        fill(&mut self.target, &outer.target);
        fill(&mut self.part, &outer.part);
        fill(&mut self.key, &outer.key);
        fill(&mut self.package, &outer.package);
        fill(&mut self.file, &outer.file);
        if self.line.is_none() {
            self.line = outer.line;
            self.column = outer.column;
        }
    }

    /// The target, part, package and file, as `sd › mk8 › ctgp-dx`, without
    /// the line.
    pub fn place(&self) -> String {
        let parts: Vec<&str> = [
            &self.target,
            &self.part,
            &self.key,
            &self.package,
            &self.file,
        ]
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect();
        parts.join(" › ")
    }

    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl fmt::Display for Location {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let place = self.place();
        formatter.write_str(&place)?;
        match (self.line, place.is_empty()) {
            (Some(line), true) => write!(formatter, "line {line}")?,
            (Some(line), false) => write!(formatter, " (line {line})")?,
            (None, _) => {}
        }
        Ok(())
    }
}

/// What went wrong.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ErrorKind {
    /// The recipe is not valid YAML, or does not have the recipe's shape.
    #[error("{0}")]
    Yaml(String),
    /// The recipe is valid YAML but says something parmentier refuses.
    #[error("{0}")]
    Recipe(String),
    #[error("cannot read {}: {error}", path.display())]
    Read { path: PathBuf, error: io::Error },
    #[error("cannot write {}: {error}", path.display())]
    Write { path: PathBuf, error: io::Error },
    #[error("cannot download {url}: {reason}")]
    Download { url: String, reason: String },
    #[error("the file does not match its SHA-256\n  expected {expected}\n  got      {actual}")]
    Mismatch { expected: Sha256, actual: Sha256 },
    #[error("{0}")]
    Github(String),
    #[error("{0}")]
    Archive(String),
    /// A hook failed, or stopped the build.
    #[error("{0}")]
    Hook(String),
    /// A Generator's placement refused an archive or a tree.
    #[error("{0}")]
    Place(String),
    #[error("{0}")]
    Collision(String),
    #[error("{0}")]
    Profile(String),
    #[error("{0}")]
    Offline(String),
    #[error("{0}")]
    Cache(String),
    /// A card cannot be compared or synced.
    #[error("{0}")]
    Card(String),
    /// The lockfile cannot be read, or lacks what `--locked` needs.
    #[error("{0}")]
    Lock(String),
    #[error("{0}")]
    Publish(String),
}

/// An error, and where in the recipe it comes from.
#[derive(Debug)]
pub struct Error {
    at: Option<Box<Location>>,
    kind: Box<ErrorKind>,
}

impl Error {
    pub fn kind(&self) -> &ErrorKind {
        &self.kind
    }

    pub fn location(&self) -> Option<&Location> {
        self.at.as_deref()
    }

    /// Adds what `at` knows and this error does not.
    #[must_use]
    pub fn at(mut self, at: &Location) -> Self {
        match &mut self.at {
            Some(mine) => mine.merge(at),
            None => self.at = Some(Box::new(at.clone())),
        }
        self
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.at.as_deref().filter(|at| !at.is_empty()) {
            Some(at) => write!(formatter, "{at}: {}", self.kind),
            None => write!(formatter, "{}", self.kind),
        }
    }
}

impl std::error::Error for Error {}

impl From<ErrorKind> for Error {
    fn from(kind: ErrorKind) -> Self {
        Self {
            at: None,
            kind: Box::new(kind),
        }
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Shorthands for the kinds of error built from a message.
pub(crate) fn recipe(message: impl Into<String>) -> Error {
    ErrorKind::Recipe(message.into()).into()
}

pub(crate) fn read(path: impl Into<PathBuf>, error: io::Error) -> Error {
    ErrorKind::Read {
        path: path.into(),
        error,
    }
    .into()
}

pub(crate) fn write(path: impl Into<PathBuf>, error: io::Error) -> Error {
    ErrorKind::Write {
        path: path.into(),
        error,
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_place_then_the_problem() {
        let at = Location::line(18, 9).target("sd").package("hekate");
        let error = recipe("no asset matches").at(&at);
        assert_eq!(error.to_string(), "sd › hekate (line 18): no asset matches");
    }

    #[test]
    fn keeps_the_inner_line_and_fills_the_rest() {
        let inner = recipe("bad").at(&Location::line(3, 1).file("/a.txt"));
        let error = inner.at(&Location::line(1, 1).target("sd").package("p"));
        assert_eq!(error.to_string(), "sd › p › /a.txt (line 3): bad");
    }
}
