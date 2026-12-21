// SPDX-License-Identifier: 0BSD
//! The publish phase: the staging folder becomes the output in one rename,
//! which refuses to replace anything.
use std::{
    fs,
    path::{Path, PathBuf},
};

use tempfile::TempDir;

use crate::{
    error::{ErrorKind, Result, write},
    sys,
};

/// A folder beside the output, removed unless it is published.
pub(crate) struct Staging {
    folder: TempDir,
    output: PathBuf,
}

/// Refuses an output that exists, or whose parent does not.
pub(crate) fn check_output(output: &Path) -> Result<()> {
    if fs::symlink_metadata(output).is_ok() {
        return Err(ErrorKind::Publish(format!(
            "{} already exists: give a path that does not",
            output.display()
        ))
        .into());
    }
    let parent = parent(output);
    if !parent.is_dir() {
        return Err(ErrorKind::Publish(format!(
            "{} is not a folder: make it first",
            parent.display()
        ))
        .into());
    }
    Ok(())
}

fn parent(output: &Path) -> &Path {
    match output.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

impl Staging {
    /// A staging folder beside `output`, so the rename stays on one filesystem.
    pub(crate) fn new(output: &Path) -> Result<Self> {
        check_output(output)?;
        let parent = parent(output);
        let folder = tempfile::Builder::new()
            .prefix(".parmentier-")
            .tempdir_in(parent)
            .map_err(|error| write(parent, error))?;
        Ok(Self {
            folder,
            output: output.to_owned(),
        })
    }

    pub(crate) fn path(&self) -> &Path {
        self.folder.path()
    }

    /// Renames the staging folder to the output.
    pub(crate) fn publish(self) -> Result<()> {
        let staged = self.folder.path().to_owned();
        // A temporary folder is private (0700); the output is not.
        sys::set_mode(&staged, crate::archive::FOLDER_MODE)
            .map_err(|error| write(&staged, error))?;
        sys::sync_dir(&staged).map_err(|error| write(&staged, error))?;
        sys::rename_noreplace(&staged, &self.output).map_err(|error| {
            ErrorKind::Publish(format!(
                "cannot rename the staging folder to {}: {error}",
                self.output.display()
            ))
        })?;
        // The output now holds the folder: it must not be removed.
        let _ = self.folder.keep();
        let parent = parent(&self.output);
        sys::sync_dir(parent).map_err(|error| write(parent, error))?;
        Ok(())
    }
}
