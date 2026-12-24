// SPDX-License-Identifier: 0BSD
//! A file's contents, kept on disk until they are copied to the tree. Nothing
//! is held whole in memory: a file can be larger than the machine's memory.
use std::{
    collections::HashMap,
    fs::File,
    io::{self, BufReader, Read, Write},
    path::{Path, PathBuf},
};

use zip::ZipArchive;

use crate::hash::{Hashed, Sha256};

/// Where a file's bytes are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Blob {
    /// A whole file, whose SHA-256 is known: a verified download, a local file,
    /// inline bytes, or a file unpacked from a RAR or 7z archive.
    File {
        path: PathBuf,
        size: u64,
        sha256: Sha256,
    },
    /// One member of a zip archive whose SHA-256 was verified as a whole.
    /// Its own SHA-256 is hashed once, when the archive is first listed, and
    /// recorded in the cache.
    ZipMember {
        archive: PathBuf,
        index: usize,
        size: u64,
        sha256: Sha256,
    },
}

impl Blob {
    pub fn size(&self) -> u64 {
        match self {
            Self::File { size, .. } | Self::ZipMember { size, .. } => *size,
        }
    }
}

/// Reads blobs, keeping each zip archive open once it is read.
#[derive(Default)]
pub struct Readers {
    zips: HashMap<PathBuf, ZipArchive<BufReader<File>>>,
}

impl Readers {
    /// Copies `blob` to `out` and returns the SHA-256 of what was copied. A
    /// whole file is trusted as verified when fetched, as the cache trusts its
    /// names (`parm cache verify` re-hashes them). A zip member must hold the
    /// size its archive states, which the archive's limits bounded, and the
    /// SHA-256 recorded when the archive was listed.
    pub fn copy(&mut self, blob: &Blob, out: &mut dyn Write) -> Result<Sha256, String> {
        let mut hashed = Hashed::new(out);
        match blob {
            Blob::File { path, .. } => {
                let mut file = File::open(path).map_err(|error| failed(path, &error))?;
                io::copy(&mut file, &mut hashed).map_err(|error| failed(path, &error))?;
                let (_, actual, _) = hashed.finish();
                Ok(actual)
            }
            Blob::ZipMember {
                archive,
                index,
                size,
                sha256,
            } => {
                let zip = self.zip(archive)?;
                let mut member = zip
                    .by_index(*index)
                    .map_err(|error| format!("cannot read {}: {error}", archive.display()))?;
                io::copy(&mut (&mut member).take(size.saturating_add(1)), &mut hashed)
                    .map_err(|error| failed(archive, &error))?;
                let (_, actual, written) = hashed.finish();
                if written != *size {
                    return Err(format!(
                        "a member of {} holds more or less than the archive states",
                        archive.display()
                    ));
                }
                if actual != *sha256 {
                    return Err(format!(
                        "a member of {} differs from what the cache recorded of it: `parm cache verify` removes the record",
                        archive.display()
                    ));
                }
                Ok(actual)
            }
        }
    }

    /// The blob's SHA-256, known without reading it.
    pub fn sha256(&mut self, blob: &Blob) -> Result<Sha256, String> {
        match blob {
            Blob::File { sha256, .. } | Blob::ZipMember { sha256, .. } => Ok(*sha256),
        }
    }

    /// The blob's bytes, for small files.
    pub fn bytes(&mut self, blob: &Blob) -> Result<Vec<u8>, String> {
        let mut bytes = Vec::new();
        self.copy(blob, &mut bytes)?;
        Ok(bytes)
    }

    fn zip(&mut self, archive: &Path) -> Result<&mut ZipArchive<BufReader<File>>, String> {
        if !self.zips.contains_key(archive) {
            let file = File::open(archive).map_err(|error| failed(archive, &error))?;
            let zip = ZipArchive::new(BufReader::new(file))
                .map_err(|error| format!("cannot read {}: {error}", archive.display()))?;
            self.zips.insert(archive.to_owned(), zip);
        }
        self.zips
            .get_mut(archive)
            .ok_or_else(|| format!("cannot read {}", archive.display()))
    }
}

fn failed(path: &Path, error: &io::Error) -> String {
    format!("cannot read {}: {error}", path.display())
}
