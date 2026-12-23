// SPDX-License-Identifier: 0BSD
//! What `parm diff` and `parm sync` print.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
};

use anyhow::Result;
use parmentier_core::{
    card::{Change, Comparison, FileState, Side, State, Take, Totals},
    recipe::path::TreePath,
    tree::Owner,
};

/// Reads `--take`: `recipe` or `card`, or `recipe:PATH` or `card:PATH`.
pub(crate) fn parse_take(text: &str) -> Result<Take, String> {
    let (side, path) = match text.split_once(':') {
        Some((side, path)) => (side, Some(path)),
        None => (text, None),
    };
    let side = match side {
        "recipe" => Side::Recipe,
        "card" => Side::Card,
        _ => return Err(format!("{side:?} is not recipe or card")),
    };
    match path {
        None => Ok(Take::All(side)),
        Some(path) => TreePath::parse(path).map(|path| Take::Path(side, path)),
    }
}

/// How much to print.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Detail {
    /// The totals, and the conflicts.
    Totals,
    /// A line per package and its files, a folder whose files all change
    /// alike taking one line, and a package whose files all do none.
    /// With `content`, how text files differ.
    Short { content: bool },
    /// Every file, and with `content`, how text files differ.
    Files { content: bool },
}

/// Prints what a sync does to the card, by package, then the conflicts not
/// settled and the totals.
pub(crate) fn print(comparison: &mut Comparison, detail: Detail) -> Result<()> {
    let target = comparison.target().clone();
    let owners = comparison.owners().to_vec();
    let files = comparison.files().to_vec();
    let (short, content) = match detail {
        Detail::Totals => (None, false),
        Detail::Short { content } => (Some(true), content),
        Detail::Files { content } => (Some(false), content),
    };
    if let Some(short) = short {
        let listed: Vec<Listed<'_>> = files
            .iter()
            .map(|file| Listed {
                path: file.path.to_string(),
                owner: &file.owner,
                kind: file.change().map(|_| kind(file)),
                alone: content && shows_content(file),
            })
            .collect();
        for owner in &owners {
            let changed: Vec<&FileState> = files
                .iter()
                .filter(|file| file.owner == *owner && file.change().is_some())
                .collect();
            if changed.is_empty() {
                continue;
            }
            // A file whose text --content shows keeps its line.
            let whole = short
                && whole(&files, owner)
                && !(content && changed.iter().any(|file| shows_content(file)));
            let (old, new) = comparison.versions(&owner.package);
            println!(
                "{target} › {owner}{}: {}{}",
                version(old, new),
                counts(&totals(&changed)),
                if whole { ", the whole package" } else { "" }
            );
            if whole {
                continue;
            }
            let lines = if short {
                shorten(&listed, owner)
            } else {
                listed
                    .iter()
                    .filter(|file| file.owner == owner)
                    .filter_map(|file| file.kind.clone().map(|kind| file.line(kind)))
                    .collect()
            };
            let by_path: BTreeMap<String, &FileState> = changed
                .iter()
                .map(|file| (file.path.to_string(), *file))
                .collect();
            for line in lines {
                println!("  {line}");
                if content
                    && line.files.is_none()
                    && let Some(file) = by_path.get(&line.path)
                {
                    print_content(comparison, file)?;
                }
            }
        }
    }
    let conflicts: Vec<&FileState> = files
        .iter()
        .filter(|file| file.change() == Some(Change::Conflict))
        .collect();
    if !conflicts.is_empty() {
        println!("conflicts:");
        for file in &conflicts {
            if let State::Conflict(conflict) = file.state {
                println!(
                    "  {} ({}): {conflict}",
                    file.path,
                    owner_of(&target, &file.owner)
                );
            }
        }
        println!(
            "settle them with --take recipe or --take card, or one with --take recipe:{}",
            conflicts[0].path
        );
    }
    let totals = comparison.totals();
    if totals == Totals::default() {
        println!("{target}: the card holds the recipe's tree");
    } else {
        println!("{target}: {}", counts(&totals));
    }
    Ok(())
}

fn owner_of(target: &impl std::fmt::Display, owner: &Owner) -> String {
    format!("{target} › {owner}")
}

/// " 1.1.4 → 1.1.5", " 1.1.5", or nothing.
fn version(old: Option<&str>, new: Option<&str>) -> String {
    match (old, new) {
        (Some(old), Some(new)) if old != new => format!(" {old} → {new}"),
        (_, Some(version)) | (Some(version), None) => format!(" {version}"),
        (None, None) => String::new(),
    }
}

fn totals(files: &[&FileState]) -> Totals {
    let mut totals = Totals::default();
    for file in files {
        match file.change() {
            None => {}
            Some(Change::Adopted) => totals.adopted += 1,
            Some(Change::Added) => totals.added += 1,
            Some(Change::Replaced) => totals.replaced += 1,
            Some(Change::Removed) => totals.removed += 1,
            Some(Change::Kept) => totals.kept += 1,
            Some(Change::Conflict) => totals.conflicts += 1,
        }
    }
    totals
}

/// "2 added, 1 replaced, 1 conflict".
fn counts(totals: &Totals) -> String {
    let conflicts = match totals.conflicts {
        1 => "1 conflict".to_owned(),
        count => format!("{count} conflicts"),
    };
    let parts = [
        (totals.added, format!("{} added", totals.added)),
        (totals.replaced, format!("{} replaced", totals.replaced)),
        (totals.removed, format!("{} removed", totals.removed)),
        (totals.kept, format!("{} kept as on the card", totals.kept)),
        (
            totals.adopted,
            format!("{} already on the card", totals.adopted),
        ),
        (totals.conflicts, conflicts),
    ];
    parts
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(_, text)| text)
        .collect::<Vec<_>>()
        .join(", ")
}

/// What a line says of a file, its path aside: `add`, or `keep` with
/// `: changed on the card`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Kind {
    verb: &'static str,
    note: String,
}

impl Kind {
    fn new(verb: &'static str, note: &str) -> Self {
        Self {
            verb,
            note: note.to_owned(),
        }
    }
}

/// What happens to one file.
fn kind(file: &FileState) -> Kind {
    match (file.state, file.settled) {
        (State::Same, _) => Kind::new("keep", ""),
        (State::Adopted, _) => Kind::new("adopt", ": already on the card"),
        (State::Added, _) => Kind::new("add", ""),
        (State::Replaced, _) => Kind::new("replace", ""),
        (State::Removed, _) => Kind::new("remove", ""),
        (State::KeptChanged, _) => Kind::new("keep", ": changed on the card"),
        (State::KeptRemoved, _) => Kind::new("keep", " off the card: removed from it"),
        (State::Conflict(conflict), None) => Kind::new("conflict", &format!(": {conflict}")),
        (State::Conflict(conflict), Some(side)) => {
            let verb = match file.change() {
                Some(Change::Added) => "add",
                Some(Change::Replaced) => "replace",
                Some(Change::Removed) => "remove",
                _ => "keep",
            };
            Kind::new(verb, &format!(": {conflict}, settled for the {side}"))
        }
    }
}

/// A file as a listing sees it.
struct Listed<'a> {
    path: String,
    owner: &'a Owner,
    /// None when a sync leaves the file as it is.
    kind: Option<Kind>,
    /// Shown on a line of its own, never in a folder's.
    alone: bool,
}

impl Listed<'_> {
    fn line(&self, kind: Kind) -> Line {
        Line {
            path: self.path.clone(),
            files: None,
            kind,
        }
    }
}

/// A line under a package: a file, or a folder of so many files.
#[derive(Debug, PartialEq, Eq)]
struct Line {
    path: String,
    files: Option<usize>,
    kind: Kind,
}

/// `add /a.txt`, or `add /atmosphere/ (12 files)`.
impl std::fmt::Display for Line {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Kind { verb, note } = &self.kind;
        match self.files {
            None => write!(formatter, "{verb} {}{note}", self.path),
            Some(files) => write!(formatter, "{verb} {}/ ({files} files){note}", self.path),
        }
    }
}

/// What a folder's files have in common.
enum Folder<'a> {
    /// One package's, all changed alike.
    One {
        owner: &'a Owner,
        kind: &'a Kind,
        files: usize,
    },
    Mixed,
}

/// The folders above `path`, outermost first, `/` aside: their spelling, and
/// a key that is the same whatever their case.
fn folders(path: &str) -> impl Iterator<Item = (&str, String)> {
    path.match_indices('/')
        .skip(1)
        .map(move |(end, _)| (&path[..end], path[..end].to_lowercase()))
}

/// The lines under `owner`'s header: its changed files, a folder taking one
/// line when it holds at least two files, all of them `owner`'s and changed
/// alike. The outermost such folder is shown.
fn shorten(listed: &[Listed<'_>], owner: &Owner) -> Vec<Line> {
    let mut summary: BTreeMap<String, Folder<'_>> = BTreeMap::new();
    for file in listed {
        for (_, key) in folders(&file.path) {
            let together = match (&file.kind, file.alone) {
                (Some(kind), false) => Some(kind),
                _ => None,
            };
            let folder = summary.entry(key).or_insert(match together {
                Some(kind) => Folder::One {
                    owner: file.owner,
                    kind,
                    files: 0,
                },
                None => Folder::Mixed,
            });
            match (folder, together) {
                (Folder::One { owner, kind, files }, Some(this))
                    if *owner == file.owner && *kind == this =>
                {
                    *files += 1;
                }
                (folder, _) => *folder = Folder::Mixed,
            }
        }
    }
    let mut shown = BTreeSet::new();
    let mut lines = Vec::new();
    for file in listed.iter().filter(|file| file.owner == owner) {
        let Some(kind) = &file.kind else { continue };
        let folder = folders(&file.path).find_map(|(path, key)| match summary.get(&key) {
            Some(Folder::One { files, .. }) if *files >= 2 => Some((path, key, *files)),
            _ => None,
        });
        match folder {
            Some((path, key, files)) => {
                if shown.insert(key) {
                    lines.push(Line {
                        path: path.to_owned(),
                        files: Some(files),
                        kind: kind.clone(),
                    });
                }
            }
            None => lines.push(file.line(kind.clone())),
        }
    }
    lines
}

/// Whether every file of `owner` changes alike: all added, all removed,
/// and so on. Conflicts are listed on their own anyway.
fn whole(files: &[FileState], owner: &Owner) -> bool {
    let mut kinds = files
        .iter()
        .filter(|file| file.owner == *owner)
        .map(|file| file.change().map(|_| kind(file)));
    let first = kinds.next().flatten();
    first.as_ref().is_some_and(|first| first.verb != "conflict")
        && kinds.all(|kind| kind.as_ref() == first.as_ref())
}

/// Whether `--content` shows how the file differs.
fn shows_content(file: &FileState) -> bool {
    matches!(
        file.state,
        State::Replaced | State::KeptChanged | State::Conflict(_)
    )
}

/// The largest text file shown with `--content`.
const LARGEST_TEXT: usize = 1 << 20;

/// How a text file on the card differs from the recipe's, as a unified diff.
fn print_content(comparison: &mut Comparison, file: &FileState) -> Result<()> {
    if !shows_content(file) {
        return Ok(());
    }
    let card = fs::read(comparison.card_path(file)).ok();
    let recipe = comparison.recipe_bytes(file)?;
    let (Some(card), Some(recipe)) = (card, recipe) else {
        return Ok(());
    };
    let text = |bytes: &[u8]| {
        (bytes.len() <= LARGEST_TEXT && !bytes.contains(&0))
            .then(|| String::from_utf8(bytes.to_vec()).ok())
            .flatten()
    };
    match (text(&card), text(&recipe)) {
        (Some(card), Some(recipe)) => {
            let diff = similar::TextDiff::from_lines(&card, &recipe);
            let shown = diff
                .unified_diff()
                .header(
                    &format!("card {}", file.path),
                    &format!("recipe {}", file.path),
                )
                .to_string();
            for line in shown.lines() {
                println!("    {line}");
            }
        }
        _ => println!("    (not text: not shown)"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use parmentier_core::recipe::Name;

    use super::{Kind, Listed, Owner, shorten};

    fn owner(package: &str) -> Owner {
        Owner {
            part: None,
            package: Name::try_from(package.to_owned()).unwrap(),
        }
    }

    /// `files` as (path, owner, verb or none when unchanged, alone).
    fn listed<'a>(files: &[(&str, &'a Owner, Option<&'static str>, bool)]) -> Vec<Listed<'a>> {
        files
            .iter()
            .map(|(path, owner, verb, alone)| Listed {
                path: (*path).to_owned(),
                owner,
                kind: verb.map(|verb| Kind::new(verb, "")),
                alone: *alone,
            })
            .collect()
    }

    fn lines(listed: &[Listed<'_>], owner: &Owner) -> Vec<String> {
        shorten(listed, owner)
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn a_folder_changed_alike_takes_one_line() {
        let (a, b) = (owner("a"), owner("b"));
        let files = listed(&[
            ("/atmosphere/contents/01/exefs/main", &a, Some("add"), false),
            ("/atmosphere/contents/01/romfs/x", &a, Some("add"), false),
            ("/atmosphere/contents/02/romfs/y", &b, Some("add"), false),
            ("/atmosphere/contents/02/romfs/z", &b, Some("add"), false),
            ("/atmosphere/hbl.nsp", &b, Some("add"), false),
            ("/payload.bin", &a, Some("add"), false),
        ]);
        assert_eq!(
            lines(&files, &a),
            ["add /atmosphere/contents/01/ (2 files)", "add /payload.bin"]
        );
        assert_eq!(
            lines(&files, &b),
            [
                "add /atmosphere/contents/02/ (2 files)",
                "add /atmosphere/hbl.nsp"
            ]
        );
    }

    #[test]
    fn a_folder_changed_otherwise_lists_its_files() {
        let a = owner("a");
        let files = listed(&[
            ("/bootloader/hekate_ipl.ini", &a, Some("replace"), false),
            ("/bootloader/res/icon.bmp", &a, Some("add"), false),
            ("/bootloader/res/logo.bmp", &a, Some("add"), false),
            ("/bootloader/sys/nyx.bin", &a, None, false),
            ("/bootloader/sys/res.pak", &a, Some("add"), false),
        ]);
        assert_eq!(
            lines(&files, &a),
            [
                "replace /bootloader/hekate_ipl.ini",
                "add /bootloader/res/ (2 files)",
                "add /bootloader/sys/res.pak",
            ]
        );
    }

    #[test]
    fn a_file_alone_in_its_folder_or_shown_alone_keeps_its_line() {
        let a = owner("a");
        let files = listed(&[
            ("/config/a/one.ini", &a, Some("replace"), true),
            ("/config/a/two.ini", &a, Some("replace"), false),
            ("/config/b/three.ini", &a, Some("replace"), false),
            ("/switch/x/x.nro", &a, Some("add"), false),
        ]);
        assert_eq!(
            lines(&files, &a),
            [
                "replace /config/a/one.ini",
                "replace /config/a/two.ini",
                "replace /config/b/three.ini",
                "add /switch/x/x.nro",
            ]
        );
    }

    #[test]
    fn folders_differing_in_case_are_one() {
        let (a, b) = (owner("a"), owner("b"));
        let files = listed(&[
            ("/Atmosphere/a", &a, Some("add"), false),
            ("/Atmosphere/b", &a, Some("add"), false),
            ("/atmosphere/c", &b, Some("add"), false),
        ]);
        assert_eq!(
            lines(&files, &a),
            ["add /Atmosphere/a", "add /Atmosphere/b"]
        );
    }
}
