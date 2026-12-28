// SPDX-License-Identifier: 0BSD
//! What `parm diff` and `parm sync` print.
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::Write as _,
    path::Path,
    process::Command,
};

use anyhow::{Context as _, Result, bail};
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

/// The user's diff tool, from `PARMENTIER_DIFF`: a program and its
/// arguments, split on spaces. `--content` runs it on each text file's two
/// sides instead of printing a unified diff.
pub(crate) struct DiffTool(Vec<String>);

impl DiffTool {
    /// The tool `PARMENTIER_DIFF` names, if it is set and not empty.
    pub(crate) fn from_env() -> Result<Option<Self>> {
        let Some(text) = env::var_os("PARMENTIER_DIFF") else {
            return Ok(None);
        };
        let Some(text) = text.to_str() else {
            bail!("PARMENTIER_DIFF is not UTF-8 text");
        };
        let words: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
        Ok((!words.is_empty()).then_some(Self(words)))
    }

    /// Runs the tool in a temporary folder, on read-only copies of a file's
    /// two sides there: `card/NAME` and `LABEL/NAME`.
    fn run(&self, name: &str, label: &str, card: &[u8], other: &[u8]) -> Result<()> {
        let folder = tempfile::tempdir().context("cannot create a folder for PARMENTIER_DIFF")?;
        let card = read_only_copy(folder.path(), "card", name, card)?;
        let other = read_only_copy(folder.path(), label, name, other)?;
        let (program, args) = self.0.split_first().context("PARMENTIER_DIFF is empty")?;
        std::io::stdout().flush()?;
        // A diff tool exits with 1 when the files differ: its status says nothing.
        Command::new(program)
            .current_dir(folder.path())
            .args(args)
            .arg(card)
            .arg(other)
            .status()
            .with_context(|| format!("cannot run PARMENTIER_DIFF's {program}"))?;
        Ok(())
    }
}

/// Writes `bytes` to `folder/side/name`, read-only, and returns its path
/// from `folder`.
fn read_only_copy(
    folder: &Path,
    side: &str,
    name: &str,
    bytes: &[u8],
) -> Result<std::path::PathBuf> {
    let path = Path::new(side).join(name);
    let full = folder.join(&path);
    fs::create_dir_all(folder.join(side))?;
    fs::write(&full, bytes)?;
    let mut permissions = fs::metadata(&full)?.permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&full, permissions)?;
    Ok(path)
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

/// Prints what a sync does to the card, by package, then the untracked
/// files, which a sync removes when `pruning`, the conflicts not settled and
/// the totals.
pub(crate) fn print(
    comparison: &mut Comparison,
    detail: Detail,
    pruning: bool,
    tool: Option<&DiffTool>,
) -> Result<()> {
    let target = comparison.target().clone();
    let owners = comparison.owners().to_vec();
    let files = comparison.files().to_vec();
    let (short, content) = match detail {
        Detail::Totals => (None, false),
        Detail::Short { content } => (Some(true), content),
        Detail::Files { content } => (Some(false), content),
    };
    if let Some(short) = short {
        let mut listed: Vec<Listed<'_>> = files
            .iter()
            .map(|file| Listed {
                path: file.path.to_string(),
                owner: Some(&file.owner),
                kind: file.change().map(|_| kind(file)),
                alone: content && shows_content(file),
            })
            .collect();
        listed.extend(comparison.untracked().iter().map(|entry| Listed {
            path: entry.path.clone(),
            owner: None,
            kind: Some(Kind::new("", "")),
            // An empty folder is no file to count in its parent's.
            alone: entry.folder,
        }));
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
            let summary = match changed.first().and_then(|file| file.change()) {
                Some(change) if whole => {
                    let files = match changed.len() {
                        1 => "1 file".to_owned(),
                        count => format!("{count} files"),
                    };
                    format!("{} ({files})", state(change))
                }
                _ => counts(&totals(&changed)),
            };
            println!("{target} › {owner}{}: {summary}", version(old, new));
            if whole {
                continue;
            }
            let lines = lines(&listed, Some(owner), short);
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
                    print_content(comparison, file, tool)?;
                }
            }
        }
        let untracked = lines(&listed, None, short);
        if !untracked.is_empty() {
            println!(
                "untracked{}:",
                if pruning {
                    ", which --prune removes"
                } else {
                    ""
                }
            );
            for line in untracked {
                println!("  {line}");
            }
        }
    }
    let conflicts: Vec<&FileState> = files
        .iter()
        .filter(|file| file.change() == Some(Change::Conflict))
        .collect();
    if !conflicts.is_empty() {
        println!("conflicts, left as on the card:");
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
            "sync --force replaces them with the recipe's files, --take recipe:{} one",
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
            Some(Change::Merged) => totals.merged += 1,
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
        (totals.added, format!("{} missing", totals.added)),
        (totals.replaced, format!("{} outdated", totals.replaced)),
        (totals.removed, format!("{} dropped", totals.removed)),
        (totals.merged, format!("{} merged", totals.merged)),
        (totals.kept, format!("{} kept as on the card", totals.kept)),
        (totals.adopted, format!("{} in place", totals.adopted)),
        (totals.untracked, format!("{} untracked", totals.untracked)),
        (totals.conflicts, conflicts),
    ];
    parts
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(_, text)| text)
        .collect::<Vec<_>>()
        .join(", ")
}

/// What a line says of a file, its path aside: `missing`, or `changed` with
/// `: on the card, kept`.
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

/// A package's state when all its files share it: `missing (11 files)`.
fn state(change: Change) -> &'static str {
    match change {
        Change::Added => "missing",
        Change::Replaced => "outdated",
        Change::Removed => "dropped by the recipe",
        Change::Merged => "merged",
        Change::Kept => "kept as on the card",
        Change::Adopted => "in place",
        Change::Conflict => "in conflict",
    }
}

/// A file's state, which a sync then settles.
fn kind(file: &FileState) -> Kind {
    let forced = |note: &str| {
        let label = match file.change() {
            Some(Change::Added) => "missing",
            Some(Change::Removed) => "dropped",
            _ => "outdated",
        };
        Kind::new(label, &format!(": {note}, taken back by --force"))
    };
    match (file.state, file.settled) {
        (State::KeptRemoved, Some(Side::Recipe)) => forced("removed from the card"),
        (State::Same | State::KeptChanged | State::Adopted, Some(Side::Recipe)) => {
            forced("changed on the card")
        }
        (State::Same, _) => Kind::new("same", ""),
        (State::Adopted, _) => Kind::new("in place", ""),
        (State::Added, _) => Kind::new("missing", ""),
        (State::Replaced, _) => Kind::new("outdated", ""),
        (State::Removed, _) => Kind::new("dropped", ""),
        (State::Merged, None) => Kind::new(
            "merged",
            ": changed by the recipe and on the card, on lines apart",
        ),
        (State::KeptChanged, _) => Kind::new("changed", ": on the card, kept"),
        (State::KeptRemoved, _) => Kind::new("removed", ": from the card, kept off it"),
        (State::Conflict(conflict), None) => Kind::new("conflict", &format!(": {conflict}")),
        (State::Merged, Some(side)) => {
            let label = match side {
                Side::Recipe => "outdated",
                Side::Card => "kept",
            };
            Kind::new(
                label,
                &format!(": changed by the recipe and on the card, settled for the {side}"),
            )
        }
        (State::Conflict(conflict), Some(side)) => {
            let label = match file.change() {
                Some(Change::Added) => "missing",
                Some(Change::Replaced) => "outdated",
                Some(Change::Removed) => "dropped",
                _ => "kept",
            };
            Kind::new(label, &format!(": {conflict}, settled for the {side}"))
        }
    }
}

/// A file as a listing sees it.
struct Listed<'a> {
    path: String,
    /// The package placing it, or none for an untracked file.
    owner: Option<&'a Owner>,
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

/// `missing /a.txt`, or `missing /atmosphere/ (12 files)`; an untracked
/// file has no verb.
impl std::fmt::Display for Line {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Kind { verb, note } = &self.kind;
        if !verb.is_empty() {
            write!(formatter, "{verb} ")?;
        }
        match self.files {
            None => write!(formatter, "{}{note}", self.path),
            Some(files) => write!(formatter, "{}/ ({files} files){note}", self.path),
        }
    }
}

/// What a folder's files have in common.
enum Folder<'a> {
    /// One package's, all changed alike.
    One {
        owner: Option<&'a Owner>,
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

/// The lines under `owner`'s header, or the untracked files' for none:
/// every file, or with `short`, [`shorten`]ed.
fn lines(listed: &[Listed<'_>], owner: Option<&Owner>, short: bool) -> Vec<Line> {
    if short {
        return shorten(listed, owner);
    }
    listed
        .iter()
        .filter(|file| file.owner == owner)
        .filter_map(|file| file.kind.clone().map(|kind| file.line(kind)))
        .collect()
}

/// The lines under `owner`'s header, or the untracked files' for none: its
/// changed files, a folder taking one line when it holds at least two files,
/// all of them `owner`'s and changed alike. The outermost such folder is
/// shown.
fn shorten(listed: &[Listed<'_>], owner: Option<&Owner>) -> Vec<Line> {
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
        State::Replaced | State::KeptChanged | State::Merged | State::Conflict(_)
    )
}

/// The largest text file shown with `--content`.
const LARGEST_TEXT: usize = 1 << 20;

/// How a text file on the card differs from the recipe's, or for a merge,
/// from what the merge writes: a unified diff, or the user's `tool`.
fn print_content(
    comparison: &mut Comparison,
    file: &FileState,
    tool: Option<&DiffTool>,
) -> Result<()> {
    if !shows_content(file) {
        return Ok(());
    }
    let card = fs::read(comparison.card_path(file)).ok();
    let (recipe, label) = match (file.merged(), file.settled) {
        (Some(merged), None) => (Some(merged.to_vec()), "merged"),
        _ => (comparison.recipe_bytes(file)?, "recipe"),
    };
    let (Some(card), Some(recipe)) = (card, recipe) else {
        return Ok(());
    };
    let text = |bytes: &[u8]| {
        (bytes.len() <= LARGEST_TEXT && !bytes.contains(&0))
            .then(|| String::from_utf8(bytes.to_vec()).ok())
            .flatten()
    };
    match (text(&card), text(&recipe), tool) {
        (Some(_), Some(_), Some(tool)) => {
            let name = file.path.name().unwrap_or("file");
            tool.run(name, label, &card, &recipe)?;
        }
        (Some(card), Some(recipe), None) => {
            let diff = similar::TextDiff::from_lines(&card, &recipe);
            let shown = diff
                .unified_diff()
                .header(
                    &format!("card {}", file.path),
                    &format!("{label} {}", file.path),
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

    /// `files` as (path, owner or none when untracked, verb or none when
    /// unchanged, alone).
    fn listed<'a>(
        files: &[(&str, Option<&'a Owner>, Option<&'static str>, bool)],
    ) -> Vec<Listed<'a>> {
        files
            .iter()
            .map(|(path, owner, verb, alone)| Listed {
                path: (*path).to_owned(),
                owner: *owner,
                kind: verb.map(|verb| Kind::new(verb, "")),
                alone: *alone,
            })
            .collect()
    }

    fn lines(listed: &[Listed<'_>], owner: Option<&Owner>) -> Vec<String> {
        shorten(listed, owner)
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn a_folder_changed_alike_takes_one_line() {
        let (a, b) = (owner("a"), owner("b"));
        let files = listed(&[
            (
                "/atmosphere/contents/01/exefs/main",
                Some(&a),
                Some("missing"),
                false,
            ),
            (
                "/atmosphere/contents/01/romfs/x",
                Some(&a),
                Some("missing"),
                false,
            ),
            (
                "/atmosphere/contents/02/romfs/y",
                Some(&b),
                Some("missing"),
                false,
            ),
            (
                "/atmosphere/contents/02/romfs/z",
                Some(&b),
                Some("missing"),
                false,
            ),
            ("/atmosphere/hbl.nsp", Some(&b), Some("missing"), false),
            ("/payload.bin", Some(&a), Some("missing"), false),
        ]);
        assert_eq!(
            lines(&files, Some(&a)),
            [
                "missing /atmosphere/contents/01/ (2 files)",
                "missing /payload.bin"
            ]
        );
        assert_eq!(
            lines(&files, Some(&b)),
            [
                "missing /atmosphere/contents/02/ (2 files)",
                "missing /atmosphere/hbl.nsp"
            ]
        );
    }

    #[test]
    fn a_folder_changed_otherwise_lists_its_files() {
        let a = owner("a");
        let files = listed(&[
            (
                "/bootloader/hekate_ipl.ini",
                Some(&a),
                Some("outdated"),
                false,
            ),
            ("/bootloader/res/icon.bmp", Some(&a), Some("missing"), false),
            ("/bootloader/res/logo.bmp", Some(&a), Some("missing"), false),
            ("/bootloader/sys/nyx.bin", Some(&a), None, false),
            ("/bootloader/sys/res.pak", Some(&a), Some("missing"), false),
        ]);
        assert_eq!(
            lines(&files, Some(&a)),
            [
                "outdated /bootloader/hekate_ipl.ini",
                "missing /bootloader/res/ (2 files)",
                "missing /bootloader/sys/res.pak",
            ]
        );
    }

    #[test]
    fn a_file_alone_in_its_folder_or_shown_alone_keeps_its_line() {
        let a = owner("a");
        let files = listed(&[
            ("/config/a/one.ini", Some(&a), Some("outdated"), true),
            ("/config/a/two.ini", Some(&a), Some("outdated"), false),
            ("/config/b/three.ini", Some(&a), Some("outdated"), false),
            ("/switch/x/x.nro", Some(&a), Some("missing"), false),
        ]);
        assert_eq!(
            lines(&files, Some(&a)),
            [
                "outdated /config/a/one.ini",
                "outdated /config/a/two.ini",
                "outdated /config/b/three.ini",
                "missing /switch/x/x.nro",
            ]
        );
    }

    #[test]
    fn folders_differing_in_case_are_one() {
        let (a, b) = (owner("a"), owner("b"));
        let files = listed(&[
            ("/Atmosphere/a", Some(&a), Some("missing"), false),
            ("/Atmosphere/b", Some(&a), Some("missing"), false),
            ("/atmosphere/c", Some(&b), Some("missing"), false),
        ]);
        assert_eq!(
            lines(&files, Some(&a)),
            ["missing /Atmosphere/a", "missing /Atmosphere/b"]
        );
    }

    #[test]
    fn untracked_files_group_by_folder_apart_from_the_recipe_s() {
        let a = owner("a");
        let files = listed(&[
            ("/emuMMC/RAW1/a", None, Some(""), false),
            ("/emuMMC/RAW1/b", None, Some(""), false),
            ("/switch/a.nro", Some(&a), None, false),
            ("/switch/old.nro", None, Some(""), false),
            ("/switch/x/", None, Some(""), true),
        ]);
        assert_eq!(
            lines(&files, None),
            ["/emuMMC/ (2 files)", "/switch/old.nro", "/switch/x/"]
        );
    }
}
