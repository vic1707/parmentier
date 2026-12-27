// SPDX-License-Identifier: 0BSD
//! Linux and macOS.
use std::{
    fs::{self, File, Metadata, OpenOptions, Permissions},
    io,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
};

use rustix::fs::{CWD, OFlags, RenameFlags, renameat_with};

/// Opens a regular file for reading. A FIFO or device is refused without
/// blocking on it.
pub(crate) fn open_regular(path: &Path) -> io::Result<(File, Metadata)> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(OFlags::NONBLOCK.bits() as i32)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    Ok((file, metadata))
}

/// Whether the file's owner, group or others may run it.
pub(crate) fn executable(metadata: &Metadata) -> bool {
    metadata.permissions().mode() & 0o111 != 0
}

/// Renames `from` to `to`, refusing to replace anything at `to`.
pub(crate) fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE).map_err(io::Error::from)
}

/// Sets the permission bits of `path`.
pub(crate) fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    fs::set_permissions(path, Permissions::from_mode(mode))
}

/// Writes a folder's entries to disk.
pub(crate) fn sync_dir(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

/// Removes the `._` file macOS writes beside `path` on FAT and exFAT, which
/// holds its extended attributes: those macOS gives whatever a process
/// writes, such as `com.apple.provenance`, which cannot be removed otherwise.
/// Elsewhere, nothing.
pub(crate) fn drop_apple_double(path: &Path) -> io::Result<()> {
    if !cfg!(target_os = "macos") {
        return Ok(());
    }
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Ok(());
    };
    let mut double = std::ffi::OsString::from("._");
    double.push(name);
    match std::fs::remove_file(folder.join(double)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    #![allow(clippy::unwrap_used)]

    #[test]
    fn the_apple_double_beside_a_path_goes() {
        let dir = tempfile::TempDir::new().unwrap();
        for name in ["._a.txt", "a.txt", "._b.txt"] {
            std::fs::write(dir.path().join(name), "x").unwrap();
        }
        super::drop_apple_double(&dir.path().join("a.txt")).unwrap();
        super::drop_apple_double(&dir.path().join("none")).unwrap();
        let mut left: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        left.sort();
        assert_eq!(left, ["._b.txt", "a.txt"]);
    }
}
