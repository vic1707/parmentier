// SPDX-License-Identifier: 0BSD
//! Writes a card's files into a recipe, for `parm adopt`: a package that
//! places them, as YAML to paste under a target's `packages`.
//!
//! A file kept in the recipe is `inline` text when it reads back exactly as
//! such: UTF-8, with one kind of line end. Any other is `inline_xz`. Files
//! copied beside the recipe are placed by `path`: as one folder when they are
//! all it holds.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write as _,
    path::Path,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use lzma_rust2::{XzOptions, XzWriter};
use serde::Deserialize;

use crate::{
    error::{ErrorKind, Result},
    recipe::{Name, source::Newline},
};

/// The largest file kept in the recipe: a bigger one is better beside it.
pub const INLINE_LIMIT: u64 = 64 * 1024;

/// One file the package places.
pub struct Adopted<'a> {
    /// Where, from the card's root: `/a/b.txt`.
    pub to: &'a str,
    pub source: Kept<'a>,
}

/// Where the recipe keeps an adopted file.
pub enum Kept<'a> {
    /// In the recipe itself: the file's bytes.
    Inline(&'a [u8]),
    /// Beside it: the `path`, relative to the recipe's folder.
    Path(&'a str),
}

/// The package `name` placing `files`, in YAML indented by 4 spaces.
pub fn package(name: &Name, files: &[Adopted]) -> Result<String> {
    let mut yaml = format!("{name}:\n    files:\n");
    for file in files {
        yaml.push_str(&entry(file)?);
    }
    Ok(yaml)
}

/// The package `name` placing the local folder `path` (ending in `/`) at
/// `unpack`, in YAML indented by 4 spaces.
pub fn folder_package(name: &Name, path: &str, unpack: &str) -> Result<String> {
    Ok(format!(
        "{name}:\n    path: {}\n    unpack: {}\n",
        scalar(path)?,
        scalar(unpack)?
    ))
}

/// The card files `paths`, such as `/a/b.txt`, copied under `local`, a
/// folder relative to `base`, as the card spells them: when they are two or
/// more, and all that the folder holding them holds, that folder as a
/// `path` and where it unpacks. A folder holding more, such as files another
/// package places, would place those twice.
pub fn whole_folder(base: &Path, local: &str, paths: &[&str]) -> Option<(String, String)> {
    if paths.len() < 2 {
        return None;
    }
    let parents: Vec<Vec<&str>> = paths
        .iter()
        .map(|path| {
            let mut names: Vec<&str> = path.split('/').filter(|name| !name.is_empty()).collect();
            names.pop();
            names
        })
        .collect();
    let first = parents.first()?;
    let depth = (0..first.len())
        .take_while(|&at| parents.iter().all(|names| names.get(at) == first.get(at)))
        .count();
    let common: String = first[..depth]
        .iter()
        .map(|name| format!("/{name}"))
        .collect();
    let walked = crate::folder::walk(&base.join(format!("{local}{common}"))).ok()?;
    let held: BTreeSet<String> = walked
        .files
        .iter()
        .map(|(path, ..)| format!("{common}{path}"))
        .collect();
    let adopted: BTreeSet<String> = paths.iter().map(|path| (*path).to_owned()).collect();
    let unpack = if common.is_empty() {
        "/".to_owned()
    } else {
        common.clone()
    };
    (held == adopted).then(|| (format!("{local}{common}/"), unpack))
}

/// A package name made from a file's: `/bootloader/nyx.ini` gives `nyx-ini`.
/// None when nothing of it is left.
pub fn name_for(path: &str) -> Option<Name> {
    let file = path.rsplit('/').find(|part| !part.is_empty())?;
    let name: String = file
        .to_lowercase()
        .chars()
        .map(|char| match char {
            'a'..='z' | '0'..='9' | '_' | '+' | '-' => char,
            _ => '-',
        })
        .skip_while(|char| !char.is_ascii_alphanumeric())
        .take(64)
        .collect();
    Name::try_from(name).ok()
}

const KEY: &str = "        ";
const FIELD: &str = "            ";
const BLOCK: &str = "                ";

/// A `files` entry.
fn entry(file: &Adopted) -> Result<String> {
    let head = format!("{KEY}{}:\n", scalar(file.to)?);
    let yaml = match file.source {
        Kept::Path(path) => format!("{head}{FIELD}path: {}\n", scalar(path)?),
        Kept::Inline(bytes) => match text(bytes) {
            Some(text) if reads_back(&format!("{head}{text}"), file.to, bytes) => {
                format!("{head}{text}")
            }
            _ => format!("{head}{}", xz(file.to, bytes)?),
        },
    };
    Ok(yaml)
}

/// `text` as one YAML scalar.
fn scalar(text: &str) -> Result<String> {
    let yaml = serde_saphyr::to_string(&text)
        .map_err(|error| ErrorKind::Card(format!("cannot write {text} in YAML: {error}")))?;
    Ok(yaml.trim_end().to_owned())
}

/// The file as `inline` text, and its `newline` when not lf: when it is
/// UTF-8 with no other line end. [`reads_back`] has the last word.
fn text(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    let lf = text.replace("\r\n", "\n");
    if lf.contains('\r') {
        return None;
    }
    let newline = if lf.len() == text.len() {
        String::new()
    } else {
        format!("{FIELD}newline: crlf\n")
    };
    if lf.is_empty() {
        return Some(format!("{FIELD}inline: \"\"\n{newline}"));
    }
    // Trailing newlines: none, one, or more.
    let chomp = if !lf.ends_with('\n') {
        "-"
    } else if lf.ends_with("\n\n") {
        "+"
    } else {
        ""
    };
    // Indented text needs its indentation said: 4, from the key's.
    let indent = match lf.lines().find(|line| !line.is_empty()) {
        Some(line) if line.starts_with(' ') => "4",
        _ => "",
    };
    let mut yaml = format!("{FIELD}inline: |{indent}{chomp}\n");
    for line in lf.strip_suffix('\n').unwrap_or(&lf).split('\n') {
        if !line.is_empty() {
            yaml.push_str(BLOCK);
        }
        yaml.push_str(line);
        yaml.push('\n');
    }
    Some(yaml + &newline)
}

/// Whether the `files` entry `yaml` places `bytes` at `to`.
fn reads_back(yaml: &str, to: &str, bytes: &[u8]) -> bool {
    #[derive(Deserialize)]
    struct Package {
        files: BTreeMap<String, Inline>,
    }
    #[derive(Deserialize)]
    struct Inline {
        inline: String,
        #[serde(default)]
        newline: Newline,
    }
    let document = format!("a:\n    files:\n{yaml}");
    let Ok(read) = crate::yaml::parse::<BTreeMap<String, Package>>(&document) else {
        return false;
    };
    let mut files = read.into_values().flat_map(|package| package.files);
    match (files.next(), files.next()) {
        (Some((key, file)), None) => key == to && file.newline.apply(&file.inline) == bytes,
        _ => false,
    }
}

/// The file as `inline_xz`, in lines of 76 characters.
fn xz(to: &str, bytes: &[u8]) -> Result<String> {
    let error = |error: std::io::Error| ErrorKind::Card(format!("cannot compress {to}: {error}"));
    let mut writer = XzWriter::new(Vec::new(), XzOptions::with_preset(9)).map_err(error)?;
    writer.write_all(bytes).map_err(error)?;
    let base64 = STANDARD.encode(writer.finish().map_err(error)?);
    let mut yaml = format!("{FIELD}inline_xz: |-");
    for (at, char) in base64.chars().enumerate() {
        if at % 76 == 0 {
            yaml.push('\n');
            yaml.push_str(BLOCK);
        }
        yaml.push(char);
    }
    yaml.push('\n');
    Ok(yaml)
}

#[cfg(test)]
mod tests;
