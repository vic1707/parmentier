// SPDX-License-Identifier: 0BSD
//! A local folder, placed as an archive is: every file and folder it holds,
//! hidden ones too. Each name is checked as a path in the tree, and links and
//! special files are refused. Nothing is copied to the cache: a small record
//! of the files, whose SHA-256 names what the folder held, stands for it.
use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{
    archive::{FILE_MODE, Failure, Listing, Member},
    blob::Blob,
    cache::Cache,
    error::{ErrorKind, Result},
    hash::{Hashed, Sha256},
    recipe::path::TreePath,
    sys,
};

/// An executable file's mode, as git records it.
const EXECUTABLE_MODE: u32 = 0o755;

/// What a folder held when it was read.
#[derive(Deserialize, Serialize)]
struct Record {
    files: Vec<RecordedFile>,
    /// Every folder below the root, empty ones included.
    folders: Vec<String>,
}

#[derive(Deserialize, Serialize)]
struct RecordedFile {
    path: String,
    size: u64,
    sha256: Sha256,
    mode: u32,
}

/// The files and folders below `root`, sorted, each file with its path on
/// this machine and whether it is executable.
pub(crate) struct Walked {
    pub files: Vec<(TreePath, PathBuf, bool)>,
    pub folders: Vec<TreePath>,
}

/// Lists everything below `root`.
pub(crate) fn walk(root: &Path) -> Result<Walked, Failure> {
    let mut walked = Walked {
        files: Vec::new(),
        folders: Vec::new(),
    };
    let mut pending = vec![(root.to_owned(), TreePath::default())];
    while let Some((folder, at)) = pending.pop() {
        let entries = fs::read_dir(&folder).map_err(|error| failed("read", &folder, &error))?;
        for entry in entries {
            let entry = entry.map_err(|error| failed("read", &folder, &error))?;
            let path = entry.path();
            let name = entry.file_name();
            let name = name
                .to_str()
                .ok_or_else(|| format!("{} is not named in UTF-8", path.display()))?;
            let child = TreePath::parse(name)
                .map_err(|reason| format!("{} has an unsafe name: {reason}", path.display()))?;
            let child = at.join(&child);
            let metadata =
                fs::symlink_metadata(&path).map_err(|error| failed("read", &path, &error))?;
            if metadata.is_dir() {
                walked.folders.push(child.clone());
                pending.push((path, child));
            } else if metadata.is_file() {
                walked.files.push((child, path, sys::executable(&metadata)));
            } else {
                return Err(format!(
                    "{} is a link or a special file: a folder holds files and folders only",
                    path.display()
                ));
            }
        }
    }
    walked.files.sort_by(|a, b| a.0.cmp(&b.0));
    walked.folders.sort();
    Ok(walked)
}

/// Reads the folder `root` and records it in the cache: the record's blob,
/// whose SHA-256 changes with any file's bytes, name or mode.
pub(crate) fn fetch(root: &Path, cache: &Cache) -> Result<Blob> {
    let walked = walk(root).map_err(ErrorKind::Archive)?;
    let mut files = Vec::new();
    for (path, local, executable) in walked.files {
        let (mut file, _) =
            sys::open_regular(&local).map_err(|error| crate::error::read(&local, error))?;
        let mut hashed = Hashed::new(io::sink());
        io::copy(&mut file, &mut hashed).map_err(|error| crate::error::read(&local, error))?;
        let (_, sha256, size) = hashed.finish();
        files.push(RecordedFile {
            path: path.to_string(),
            size,
            sha256,
            mode: if executable {
                EXECUTABLE_MODE
            } else {
                FILE_MODE
            },
        });
    }
    let record = Record {
        files,
        folders: walked.folders.iter().map(ToString::to_string).collect(),
    };
    let bytes = serde_json::to_vec(&record)
        .map_err(|error| ErrorKind::Cache(format!("cannot record {}: {error}", root.display())))?;
    cache.store_bytes(&bytes, None)
}

/// The listing the record in `blob` gives of the folder `root`: each file
/// read from the folder itself.
pub(crate) fn listing(blob: &Blob, root: &Path) -> Result<Listing, Failure> {
    let lost = || format!("the record of {} was lost", root.display());
    let Blob::File { path, .. } = blob else {
        return Err(lost());
    };
    let bytes = fs::read(path).map_err(|_| lost())?;
    let record: Record = serde_json::from_slice(&bytes).map_err(|_| lost())?;
    let tree_path = |text: &str| TreePath::parse(text).map_err(|_| lost());
    let files = record
        .files
        .into_iter()
        .map(|file| {
            let path = tree_path(&file.path)?;
            Ok(Member {
                blob: Blob::File {
                    path: path.under(root),
                    size: file.size,
                    sha256: file.sha256,
                },
                path,
                mode: file.mode,
            })
        })
        .collect::<Result<_, Failure>>()?;
    let folders = record
        .folders
        .iter()
        .map(|folder| tree_path(folder))
        .collect::<Result<_, Failure>>()?;
    Ok(Listing { files, folders })
}

fn failed(what: &str, path: &Path, error: &io::Error) -> Failure {
    format!("cannot {what} {}: {error}", path.display())
}
