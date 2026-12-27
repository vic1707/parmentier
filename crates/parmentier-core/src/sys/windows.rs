// SPDX-License-Identifier: 0BSD
//! Windows. It keeps no Unix modes, and its folders cannot be synced on their
//! own: NTFS journals its folders' entries itself.
use std::{
    fs::{self, File, Metadata},
    io,
    path::Path,
};

/// Opens a regular file for reading. Anything else is refused.
pub(crate) fn open_regular(path: &Path) -> io::Result<(File, Metadata)> {
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    Ok((file, metadata))
}

/// Windows keeps no Unix modes: nothing is executable.
pub(crate) fn executable(_metadata: &Metadata) -> bool {
    false
}

/// Renames the folder `from` to `to`, refusing to replace anything at `to`.
/// Windows never renames a folder over another folder. A file made at `to`
/// between the check and the rename could be replaced: `to` is a path the
/// user chose, so the race is accepted.
pub(crate) fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    match fs::symlink_metadata(to) {
        Ok(_) => Err(io::Error::from(io::ErrorKind::AlreadyExists)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => fs::rename(from, to),
        Err(error) => Err(error),
    }
}

/// Windows keeps no Unix modes: nothing to set.
pub(crate) fn set_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

/// Nothing to do: NTFS writes a folder's entries to disk itself.
pub(crate) fn sync_dir(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// macOS's `._` files: none on Windows.
pub(crate) fn drop_apple_double(_path: &Path) -> io::Result<()> {
    Ok(())
}
