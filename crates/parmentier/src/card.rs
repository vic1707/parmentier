// SPDX-License-Identifier: 0BSD
//! What `parm diff` and `parm sync` print.
use std::fs;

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
    /// A line per package, then the conflicts and the totals.
    Packages,
    /// Every file too, and with `content`, how text files differ.
    Files { content: bool },
}

/// Prints what a sync does to the card, by package, then the conflicts not
/// settled and the totals.
pub(crate) fn print(comparison: &mut Comparison, detail: Detail) -> Result<()> {
    let target = comparison.target().clone();
    let owners = comparison.owners().to_vec();
    let files = comparison.files().to_vec();
    if detail != Detail::Totals {
        for owner in &owners {
            let changed: Vec<&FileState> = files
                .iter()
                .filter(|file| file.owner == *owner && file.change().is_some())
                .collect();
            if changed.is_empty() {
                continue;
            }
            let (old, new) = comparison.versions(&owner.package);
            println!(
                "{target} › {owner}{}: {}",
                version(old, new),
                counts(&totals(&changed))
            );
            if let Detail::Files { content } = detail {
                for file in changed {
                    println!("  {}", line(file));
                    if content {
                        print_content(comparison, file)?;
                    }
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

/// What happens to one file.
fn line(file: &FileState) -> String {
    let path = &file.path;
    match (file.state, file.settled) {
        (State::Same, _) => format!("keep {path}"),
        (State::Adopted, _) => format!("adopt {path}: already on the card"),
        (State::Added, _) => format!("add {path}"),
        (State::Replaced, _) => format!("replace {path}"),
        (State::Removed, _) => format!("remove {path}"),
        (State::KeptChanged, _) => format!("keep {path}: changed on the card"),
        (State::KeptRemoved, _) => format!("keep {path} off the card: removed from it"),
        (State::Conflict(conflict), None) => format!("conflict {path}: {conflict}"),
        (State::Conflict(conflict), Some(side)) => {
            let verb = match file.change() {
                Some(Change::Added) => "add",
                Some(Change::Replaced) => "replace",
                Some(Change::Removed) => "remove",
                _ => "keep",
            };
            format!("{verb} {path}: {conflict}, settled for the {side}")
        }
    }
}

/// The largest text file shown with `--content`.
const LARGEST_TEXT: usize = 1 << 20;

/// How a text file on the card differs from the recipe's, as a unified diff.
fn print_content(comparison: &mut Comparison, file: &FileState) -> Result<()> {
    let shown = matches!(
        file.state,
        State::Replaced | State::KeptChanged | State::Conflict(_)
    );
    if !shown {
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
