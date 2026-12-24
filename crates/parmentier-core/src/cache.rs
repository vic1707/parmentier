// SPDX-License-Identifier: 0BSD
//! The cache: verified files by SHA-256, and what GitHub said about commits.
use std::{
    fs::{self, File},
    io::{self, BufWriter, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use serde::{Serialize, de::DeserializeOwned};
use tempfile::{NamedTempFile, TempDir};

use crate::{
    blob::Blob,
    error::{ErrorKind, Result, read, write},
    hash::{Hashed, Sha256},
};

/// The cache folder. Without one named, a temporary folder is used and
/// removed when the cache is dropped.
#[derive(Debug)]
pub struct Cache {
    root: PathBuf,
    _temporary: Option<TempDir>,
}

/// What `gc` removed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Collected {
    pub blobs: u64,
    pub bytes: u64,
    pub partial: u64,
}

/// What `verify` found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Verified {
    pub checked: u64,
    /// Blobs whose content did not match their name, now removed.
    pub removed: Vec<Sha256>,
}

impl Cache {
    /// The cache at `root`, made if needed.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        fs::create_dir_all(&root).map_err(|error| write(&root, error))?;
        Ok(Self {
            root,
            _temporary: None,
        })
    }

    /// A cache for one build, removed when dropped.
    pub fn temporary() -> Result<Self> {
        let temporary = tempfile::Builder::new()
            .prefix("parmentier-cache-")
            .tempdir()
            .map_err(|error| write(std::env::temp_dir(), error))?;
        Ok(Self {
            root: temporary.path().to_owned(),
            _temporary: Some(temporary),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where the blob with this SHA-256 is, or would be.
    pub fn blob_path(&self, sha256: Sha256) -> PathBuf {
        let hex = sha256.hex();
        self.root.join("blobs").join(&hex[..2]).join(hex)
    }

    /// The blob with this SHA-256, if the cache holds it. Its name is trusted.
    pub fn blob(&self, sha256: Sha256) -> Option<Blob> {
        let path = self.blob_path(sha256);
        let metadata = fs::metadata(&path).ok().filter(fs::Metadata::is_file)?;
        self.touch(sha256);
        Some(Blob::File {
            path,
            size: metadata.len(),
            sha256,
        })
    }

    /// Records that a build used the blob, for `gc`. A failure only makes
    /// `gc` remove the blob sooner.
    fn touch(&self, sha256: Sha256) {
        let folder = self.root.join("used");
        let stamp = folder.join(sha256.hex());
        let _ = fs::create_dir_all(&folder)
            .and_then(|()| File::create(&stamp))
            .and_then(|file| file.set_modified(SystemTime::now()));
    }

    /// A file to write a blob into before it is verified.
    pub fn pending(&self) -> Result<Pending> {
        let folder = self.root.join("partial");
        fs::create_dir_all(&folder).map_err(|error| write(&folder, error))?;
        let file = NamedTempFile::new_in(&folder).map_err(|error| write(&folder, error))?;
        Ok(Pending {
            file: Hashed::new(BufWriter::new(file)),
        })
    }

    /// Stores what `pending` holds under its SHA-256, which must be
    /// `expected` when given.
    pub fn store(&self, pending: Pending, expected: Option<Sha256>) -> Result<Blob> {
        let (writer, sha256, size) = pending.file.finish();
        if let Some(expected) = expected.filter(|expected| *expected != sha256) {
            return Err(ErrorKind::Mismatch {
                expected,
                actual: sha256,
            }
            .into());
        }
        let file = writer
            .into_inner()
            .map_err(|error| write(self.root.join("partial"), error.into_error()))?;
        file.as_file()
            .sync_all()
            .map_err(|error| write(file.path(), error))?;
        let path = self.blob_path(sha256);
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder).map_err(|error| write(folder, error))?;
        }
        // Another build may have stored the same blob: the bytes are the same.
        file.persist(&path)
            .map_err(|error| write(&path, error.error))?;
        self.touch(sha256);
        Ok(Blob::File { path, size, sha256 })
    }

    /// Stores `bytes`.
    pub fn store_bytes(&self, bytes: &[u8], expected: Option<Sha256>) -> Result<Blob> {
        let sha256 = Sha256::of(bytes);
        if let Some(blob) = self
            .blob(sha256)
            .filter(|_| expected.is_none_or(|e| e == sha256))
        {
            return Ok(blob);
        }
        let mut pending = self.pending()?;
        pending
            .write_all(bytes)
            .map_err(|error| write(self.root.join("partial"), error))?;
        self.store(pending, expected)
    }

    /// A JSON record under `relative`, if the cache holds a readable one.
    pub(crate) fn record<T: DeserializeOwned>(&self, relative: &Path) -> Option<T> {
        let bytes = fs::read(self.root.join(relative)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    /// Writes a JSON record under `relative`, atomically.
    pub(crate) fn set_record<T: Serialize>(&self, relative: &Path, value: &T) -> Result<()> {
        let path = self.root.join(relative);
        let folder = path.parent().unwrap_or(&self.root);
        fs::create_dir_all(folder).map_err(|error| write(folder, error))?;
        let bytes =
            serde_json::to_vec(value).map_err(|error| write(&path, io::Error::other(error)))?;
        let mut file = NamedTempFile::new_in(folder).map_err(|error| write(folder, error))?;
        file.write_all(&bytes)
            .map_err(|error| write(&path, error))?;
        file.persist(&path)
            .map_err(|error| write(&path, error.error))?;
        Ok(())
    }

    /// Removes partial files, and blobs no build used in `older_than`.
    pub fn gc(&self, older_than: Duration) -> Result<Collected> {
        let mut collected = Collected::default();
        let now = SystemTime::now();
        for path in files(&self.root.join("partial"))? {
            fs::remove_file(&path).map_err(|error| write(&path, error))?;
            collected.partial += 1;
        }
        for path in self.blobs()? {
            let Some(hex) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let stamp = self.root.join("used").join(hex);
            let used = fs::metadata(&stamp)
                .or_else(|_| fs::metadata(&path))
                .and_then(|metadata| metadata.modified())
                .map_err(|error| read(&path, error))?;
            let age = now.duration_since(used).unwrap_or_default();
            if age >= older_than {
                let size = fs::metadata(&path).map(|m| m.len()).unwrap_or_default();
                fs::remove_file(&path).map_err(|error| write(&path, error))?;
                let _ = fs::remove_file(&stamp);
                collected.blobs += 1;
                collected.bytes += size;
            }
        }
        Ok(collected)
    }

    /// Hashes every blob, and removes those whose content does not match
    /// their name. Also removes the records of zip archives' members, which
    /// the next build hashes again.
    pub fn verify(&self) -> Result<Verified> {
        let mut verified = Verified::default();
        let zips = self.root.join("zip");
        match fs::remove_dir_all(&zips) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(write(&zips, error)),
        }
        for path in self.blobs()? {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            let named: Option<Sha256> = name.parse().ok();
            let mut file = File::open(&path).map_err(|error| read(&path, error))?;
            let mut hashed = Hashed::new(io::sink());
            io::copy(&mut file, &mut hashed).map_err(|error| read(&path, error))?;
            let (_, actual, _) = hashed.finish();
            verified.checked += 1;
            if named != Some(actual) {
                fs::remove_file(&path).map_err(|error| write(&path, error))?;
                if let Some(named) = named {
                    verified.removed.push(named);
                }
            }
        }
        Ok(verified)
    }

    /// Every blob's path, sorted.
    fn blobs(&self) -> Result<Vec<PathBuf>> {
        let mut blobs = Vec::new();
        for folder in folders(&self.root.join("blobs"))? {
            blobs.extend(files(&folder)?);
        }
        Ok(blobs)
    }
}

/// The entries of `folder` that `keep` accepts, sorted. A missing folder has none.
fn entries(folder: &Path, keep: fn(&fs::FileType) -> bool) -> Result<Vec<PathBuf>> {
    let listing = match fs::read_dir(folder) {
        Ok(listing) => listing,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(read(folder, error)),
    };
    let mut paths = Vec::new();
    for entry in listing {
        let entry = entry.map_err(|error| read(folder, error))?;
        let kind = entry
            .file_type()
            .map_err(|error| read(entry.path(), error))?;
        if keep(&kind) {
            paths.push(entry.path());
        }
    }
    paths.sort();
    Ok(paths)
}

fn files(folder: &Path) -> Result<Vec<PathBuf>> {
    entries(folder, fs::FileType::is_file)
}

fn folders(folder: &Path) -> Result<Vec<PathBuf>> {
    entries(folder, fs::FileType::is_dir)
}

/// A blob being written, hashed as it is written.
pub struct Pending {
    file: Hashed<BufWriter<NamedTempFile>>,
}

impl Write for Pending {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.file.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Pending {
    /// Copies `reader` in, failing past `limit` bytes.
    pub(crate) fn fill(&mut self, reader: &mut dyn Read, limit: u64) -> io::Result<u64> {
        let copied = io::copy(&mut reader.take(limit.saturating_add(1)), self)?;
        if copied > limit {
            return Err(io::Error::other(format!(
                "larger than the {limit}-byte limit"
            )));
        }
        Ok(copied)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_by_hash_and_refuses_a_mismatch() {
        let cache = Cache::temporary().unwrap();
        let blob = cache.store_bytes(b"hello", None).unwrap();
        let sha = Sha256::of(b"hello");
        assert_eq!(blob, cache.blob(sha).unwrap());
        assert_eq!(fs::read(cache.blob_path(sha)).unwrap(), b"hello");
        let error = cache.store_bytes(b"other", Some(sha)).unwrap_err();
        assert!(matches!(error.kind(), ErrorKind::Mismatch { .. }));
        assert!(cache.blob(Sha256::of(b"other")).is_none());
    }

    #[test]
    fn verify_removes_a_blob_that_changed() {
        let cache = Cache::temporary().unwrap();
        cache.store_bytes(b"good", None).unwrap();
        let bad = Sha256::of(b"bad");
        cache.store_bytes(b"bad", None).unwrap();
        fs::write(cache.blob_path(bad), b"tampered").unwrap();
        let verified = cache.verify().unwrap();
        assert_eq!(verified.checked, 2);
        assert_eq!(verified.removed, [bad]);
        assert!(cache.blob(Sha256::of(b"good")).is_some());
    }

    #[test]
    fn gc_removes_unused_blobs_and_partial_files() {
        let cache = Cache::temporary().unwrap();
        cache.store_bytes(b"old", None).unwrap();
        assert_eq!(cache.gc(Duration::from_secs(3600)).unwrap().blobs, 0);
        drop(
            cache
                .pending()
                .unwrap()
                .file
                .finish()
                .0
                .into_inner()
                .unwrap()
                .keep(),
        );
        let collected = cache.gc(Duration::ZERO).unwrap();
        assert_eq!(collected.blobs, 1);
        assert_eq!(collected.partial, 1);
    }
}
