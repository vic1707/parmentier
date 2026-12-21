// SPDX-License-Identifier: 0BSD
//! The materialize phase: a valid tree, written to a folder in sorted order.
use std::{
    fs::{self, File},
    io::BufWriter,
    path::Path,
};

use crate::{
    blob::Readers,
    error::{ErrorKind, Result, write},
    sys,
    tree::Tree,
};

/// Writes `tree` into `root`, an empty folder, and syncs it.
pub(crate) fn materialize(tree: &Tree, root: &Path, readers: &mut Readers) -> Result<()> {
    for folder in tree.folders() {
        let path = folder.path.under(root);
        fs::create_dir(&path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                ErrorKind::Profile(format!(
                    "{} clashes with another folder of the tree: the folder being written ignores case, but the {} profile does not",
                    folder.path,
                    tree.profile()
                ))
                .into()
            } else {
                write(&path, error)
            }
        })?;
    }
    for node in tree.files() {
        let path = node.path.under(root);
        let file = File::create_new(&path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                ErrorKind::Profile(format!(
                    "{} clashes with another file of the tree: the folder being written ignores case, but the {} profile does not",
                    node.path,
                    tree.profile()
                ))
                .into()
            } else {
                write(&path, error)
            }
        })?;
        let mut writer = BufWriter::new(file);
        readers
            .copy(&node.blob, &mut writer)
            .map_err(|reason| ErrorKind::Cache(format!("{}: {reason}", node.path)))?;
        let file = writer
            .into_inner()
            .map_err(|error| write(&path, error.into_error()))?;
        file.sync_all().map_err(|error| write(&path, error))?;
        sys::set_mode(&path, node.mode).map_err(|error| write(&path, error))?;
    }
    // Deepest first, so every folder's entries are on disk before it is.
    for folder in tree.folders().collect::<Vec<_>>().into_iter().rev() {
        let path = folder.path.under(root);
        sys::set_mode(&path, folder.mode).map_err(|error| write(&path, error))?;
        sys::sync_dir(&path).map_err(|error| write(&path, error))?;
    }
    sys::sync_dir(root).map_err(|error| write(root, error))?;
    Ok(())
}
