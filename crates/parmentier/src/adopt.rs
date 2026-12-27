// SPDX-License-Identifier: 0BSD
//! `parm adopt`: a package for a card's untracked files.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use parmentier_core::{
    adopt::{self, Adopted, INLINE_LIMIT, Kept},
    card::{Comparison, Untracked},
    recipe::Name,
};

/// An adopted file's bytes, or its copy's `path`.
enum Owned {
    Bytes(Vec<u8>),
    Path(String),
}

/// The package `name` that places the untracked files `paths` name: kept in
/// the recipe, or copied under `local`, a folder relative to the recipe's,
/// `base`.
pub fn package(
    comparison: &Comparison,
    base: &Path,
    paths: &[String],
    local: Option<&Path>,
    name: Option<Name>,
) -> Result<String> {
    let mut found: Vec<&Untracked> = Vec::new();
    for path in paths {
        for untracked in comparison.untracked_at(path)? {
            if !found.iter().any(|known| known.path == untracked.path) {
                found.push(untracked);
            }
        }
    }
    let owned = match local {
        None => found.iter().map(|untracked| read(untracked)).collect(),
        Some(local) => copy(&found, base, local),
    }?;
    let whole = local.and_then(Path::to_str).and_then(|local| {
        let paths: Vec<&str> = found
            .iter()
            .map(|untracked| untracked.path.as_str())
            .collect();
        adopt::whole_folder(base, local.trim_end_matches('/'), &paths)
    });
    // Named after the folder, or the first file.
    let named = whole.as_ref().map_or_else(
        || found.first().map(|first| first.path.as_str()),
        |(_, unpack)| Some(unpack.as_str()),
    );
    let name = match name {
        Some(name) => name,
        None => named
            .and_then(adopt::name_for)
            .or_else(|| found.first().and_then(|first| adopt::name_for(&first.path)))
            .context("cannot name the package after its file: give --name")?,
    };
    if let Some((path, unpack)) = whole {
        return Ok(adopt::folder_package(&name, &path, &unpack)?);
    }
    let files: Vec<Adopted> = found
        .iter()
        .zip(&owned)
        .map(|(untracked, owned)| Adopted {
            to: &untracked.path,
            source: match owned {
                Owned::Bytes(bytes) => Kept::Inline(bytes),
                Owned::Path(path) => Kept::Path(path),
            },
        })
        .collect();
    Ok(adopt::package(&name, &files)?)
}

/// The file's bytes, when a recipe can keep them.
fn read(untracked: &Untracked) -> Result<Owned> {
    let on_card = untracked.on_card();
    let cannot = || format!("cannot read {}", on_card.display());
    let size = fs::metadata(on_card).with_context(cannot)?.len();
    if size > INLINE_LIMIT {
        bail!(
            "{} holds {size} bytes, more than a recipe keeps inline ({} KiB): copy it beside the recipe with --local DIR",
            untracked.path,
            INLINE_LIMIT / 1024
        );
    }
    Ok(Owned::Bytes(fs::read(on_card).with_context(cannot)?))
}

/// Copies the files under `local`, as the card spells them, and gives the
/// `path` of each. Refuses before copying anything when a copy would replace
/// another file.
fn copy(found: &[&Untracked], base: &Path, local: &Path) -> Result<Vec<Owned>> {
    if local.is_absolute() {
        bail!(
            "--local takes a folder relative to the recipe's, not {}",
            local.display()
        );
    }
    let Some(local) = local.to_str() else {
        bail!("--local takes a folder named in UTF-8");
    };
    let local = local.trim_end_matches('/');
    let mut copies: Vec<(String, PathBuf, bool)> = Vec::new();
    for untracked in found {
        let path = format!("{local}{}", untracked.path);
        let to = base.join(&path);
        let there = to.exists();
        if there {
            let read = |path: &Path| {
                fs::read(path).with_context(|| format!("cannot read {}", path.display()))
            };
            if read(&to)? != read(untracked.on_card())? {
                bail!(
                    "{} exists, and differs from the card's {}: remove it, or name another folder",
                    to.display(),
                    untracked.path
                );
            }
        }
        copies.push((path, to, there));
    }
    let mut owned = Vec::new();
    for ((path, to, there), untracked) in copies.into_iter().zip(found) {
        if !there {
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent)
                    .with_context(|| format!("cannot create {}", parent.display()))?;
            }
            fs::copy(untracked.on_card(), &to)
                .with_context(|| format!("cannot copy {} to {}", untracked.path, to.display()))?;
        }
        owned.push(Owned::Path(path));
    }
    Ok(owned)
}
