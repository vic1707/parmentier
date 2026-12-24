// SPDX-License-Identifier: 0BSD
//! The files and folders of a zip, RAR or 7z archive. Every name is checked as
//! a path inside the tree before anything is written, links are refused, and
//! sizes are bounded while the files are copied.
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    fs::File,
    io::{self, BufReader, Read, Write},
    path::{Path, PathBuf},
    rc::Rc,
};

use serde::{Deserialize, Serialize};

use crate::{
    blob::Blob,
    cache::{Cache, Pending},
    hash::{Hashed, Sha256},
    recipe::{Limits, path::TreePath, source::ArchivePath},
};

/// Why an archive is refused.
pub(crate) type Failure = String;

/// A file's mode when its archive states none.
pub const FILE_MODE: u32 = 0o644;
/// Every folder's mode.
pub const FOLDER_MODE: u32 = 0o755;

/// What an archive holds, sorted by path.
#[derive(Clone, Debug, Default)]
pub struct Listing {
    pub files: Vec<Member>,
    /// The folders the archive lists, including empty ones.
    pub folders: Vec<TreePath>,
}

/// One file of an archive.
#[derive(Clone, Debug)]
pub struct Member {
    pub path: TreePath,
    pub blob: Blob,
    /// Permission bits: `rwx` for owner, group and others.
    pub mode: u32,
}

impl Listing {
    /// The file the recipe names by its path in the archive.
    pub fn member(&self, name: &ArchivePath) -> Result<&Member, Failure> {
        self.files
            .iter()
            .find(|member| member.path == **name)
            .ok_or_else(|| {
                format!("the archive holds no file {name}: give its path as the archive lists it")
            })
    }

    /// Every folder: those listed and those the files imply, sorted.
    pub fn all_folders(&self) -> Vec<TreePath> {
        let mut folders: Vec<TreePath> = self
            .files
            .iter()
            .flat_map(|member| member.path.parents())
            .chain(self.folders.iter().cloned())
            .collect();
        folders.sort();
        folders.dedup();
        folders
    }
}

/// The archive formats read, told apart by their first bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    Zip,
    /// Any RAR version, from RAR 1.3 to RAR 7.
    Rar,
    /// 7z, version 0.2 to 0.4 of the format.
    SevenZ,
}

/// The first bytes of a 7z archive.
const SEVENZ_SIGNATURE: &[u8] = b"7z\xBC\xAF\x27\x1C";

impl Format {
    /// Anything that does not start as a RAR or 7z archive is read as a zip,
    /// which may itself start with other data (a self-extracting stub).
    fn of_file(path: &Path) -> Result<Self, Failure> {
        let mut head = Vec::with_capacity(16);
        File::open(path)
            .and_then(|file| file.take(16).read_to_end(&mut head))
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        Ok(if rars::ArchiveReader::detect(&head).is_ok() {
            Self::Rar
        } else if head.starts_with(SEVENZ_SIGNATURE) {
            Self::SevenZ
        } else {
            Self::Zip
        })
    }
}

const NOT_AN_ARCHIVE: &str = "expected a zip, RAR or 7z archive";

/// Lists the archive in `blob`, a whole verified file.
pub(crate) fn list(blob: &Blob, cache: &Cache, limits: &Limits) -> Result<Listing, Failure> {
    let Blob::File { path, sha256, .. } = blob else {
        return Err("an archive inside an archive is not read: take it with `member` first".into());
    };
    let mut listing = match Format::of_file(path)? {
        Format::Zip => zip_list(path, *sha256, cache, limits)?,
        Format::Rar => rar_list(path, *sha256, cache, limits)?,
        Format::SevenZ => sevenz_list(path, *sha256, cache, limits)?,
    };
    listing.files.sort_by(|a, b| a.path.cmp(&b.path));
    listing.folders.sort();
    Ok(listing)
}

/// The paths an archive holds, checked as they are listed: each once, and at
/// least one file. macOS metadata (`__MACOSX/`, `._*`) is left out.
struct Names {
    seen: BTreeMap<TreePath, bool>,
    files: u64,
    total: u64,
    limits: Limits,
}

impl Names {
    fn new(limits: &Limits) -> Self {
        Self {
            seen: BTreeMap::new(),
            files: 0,
            total: 0,
            limits: *limits,
        }
    }

    /// The entry's path, or `None` for macOS metadata.
    fn add(&mut self, name: &str, folder: bool, size: u64) -> Result<Option<TreePath>, Failure> {
        let trimmed = name.trim_end_matches(['/', '\\']);
        let base = trimmed.rsplit(['/', '\\']).next().unwrap_or_default();
        if trimmed == "__MACOSX" || trimmed.starts_with("__MACOSX/") || base.starts_with("._") {
            return Ok(None);
        }
        let path = TreePath::parse_member(trimmed)
            .map_err(|reason| format!("the archive holds an unsafe path {name:?}: {reason}"))?;
        if path.is_root() {
            return if folder {
                Ok(None)
            } else {
                Err(format!("the archive holds a file without a name: {name:?}"))
            };
        }
        if let Some(was_folder) = self.seen.insert(path.clone(), folder) {
            // A folder may be listed again, as some tools do; a file may not.
            if !(folder && was_folder) {
                return Err(format!("the archive lists {path} twice"));
            }
        }
        if !folder {
            self.files += 1;
            let limit = *self.limits.archive_member;
            if size > limit {
                return Err(format!(
                    "{path} unpacks to {size} bytes, more than limits.archive_member ({limit})"
                ));
            }
            self.total = self.total.saturating_add(size);
            let total = *self.limits.archive_total;
            if self.total > total {
                return Err(format!(
                    "the archive unpacks to more than limits.archive_total ({total} bytes)"
                ));
            }
        }
        Ok(Some(path))
    }

    fn finish(self) -> Result<(), Failure> {
        if self.files == 0 {
            return Err("the archive holds no files".into());
        }
        Ok(())
    }
}

/// Unix file types, from the top bits of a mode.
const TYPE_MASK: u32 = 0o170_000;
const SYMLINK: u32 = 0o120_000;
const REGULAR: u32 = 0o100_000;

/// The permission bits of a Unix mode: setuid, setgid and sticky are dropped.
fn permissions(mode: u32) -> u32 {
    mode & 0o777
}

/// What the cache keeps of a zip archive: its members' SHA-256, by index, so
/// that comparing a tree with a card reads no member.
#[derive(Default, Deserialize, Serialize)]
struct ZipRecord {
    members: BTreeMap<usize, Sha256>,
}

/// The cache's record of the zip archive `sha256`.
fn zip_record(sha256: Sha256) -> PathBuf {
    PathBuf::from("zip").join(format!("{}.json", sha256.hex()))
}

fn zip_list(
    path: &Path,
    archive_sha256: Sha256,
    cache: &Cache,
    limits: &Limits,
) -> Result<Listing, Failure> {
    let file =
        File::open(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let mut zip = zip::ZipArchive::new(BufReader::new(file)).map_err(|_| NOT_AN_ARCHIVE)?;
    let mut names = Names::new(limits);
    let mut listing = Listing::default();
    let record_path = zip_record(archive_sha256);
    let recorded: ZipRecord = cache.record(&record_path).unwrap_or_default();
    let mut hashed = ZipRecord::default();
    for index in 0..zip.len() {
        let entry = zip
            .by_index_raw(index)
            .map_err(|error| format!("cannot read the archive: {error}"))?;
        let name = entry
            .name()
            .map_err(|error| format!("the archive holds a name that is not UTF-8: {error}"))?
            .into_owned();
        let unix = entry.unix_mode();
        if entry.is_symlink() || unix.is_some_and(|mode| mode & TYPE_MASK == SYMLINK) {
            return Err(format!("the archive's {name} is a link, which is refused"));
        }
        if entry.encrypted() {
            return Err(format!("the archive's {name} is encrypted"));
        }
        let folder = entry.is_dir();
        if !folder
            && (!entry.is_file()
                || unix.is_some_and(|mode| mode & TYPE_MASK != 0 && mode & TYPE_MASK != REGULAR))
        {
            return Err(format!("the archive's {name} is not a regular file"));
        }
        let size = entry.size();
        let mode = unix.map_or(FILE_MODE, permissions);
        drop(entry);
        let Some(member) = names.add(&name, folder, size)? else {
            continue;
        };
        if folder {
            listing.folders.push(member);
            continue;
        }
        let sha256 = match recorded.members.get(&index) {
            Some(sha256) => *sha256,
            None => zip_member_sha256(&mut zip, index, size)?,
        };
        hashed.members.insert(index, sha256);
        listing.files.push(Member {
            path: member,
            blob: Blob::ZipMember {
                archive: path.to_owned(),
                index,
                size,
                sha256,
            },
            mode,
        });
    }
    names.finish()?;
    if hashed.members != recorded.members {
        // A failure to record only costs hashing the members again next time.
        let _ = cache.set_record(&record_path, &hashed);
    }
    Ok(listing)
}

/// Hashes a zip member, which must hold the size the archive states.
fn zip_member_sha256(
    zip: &mut zip::ZipArchive<BufReader<File>>,
    index: usize,
    size: u64,
) -> Result<Sha256, Failure> {
    let mut member = zip
        .by_index(index)
        .map_err(|error| format!("cannot read the archive: {error}"))?;
    let mut hashed = Hashed::new(io::sink());
    io::copy(&mut (&mut member).take(size.saturating_add(1)), &mut hashed)
        .map_err(|error| format!("cannot read the archive: {error}"))?;
    let (_, sha256, written) = hashed.finish();
    if written != size {
        return Err("a member holds more or less than the archive states".into());
    }
    Ok(sha256)
}

/// What the cache keeps of an unpacked RAR or 7z archive.
#[derive(Deserialize, Serialize)]
struct UnpackedRecord {
    files: Vec<UnpackedFile>,
    folders: Vec<String>,
}

#[derive(Deserialize, Serialize)]
struct UnpackedFile {
    path: String,
    sha256: Sha256,
    mode: u32,
}

/// A RAR archive is unpacked into the cache: its files may depend on each
/// other (a "solid" archive), so one cannot be read on its own.
fn rar_list(
    path: &Path,
    sha256: Sha256,
    cache: &Cache,
    limits: &Limits,
) -> Result<Listing, Failure> {
    let record_path = PathBuf::from("rar").join(format!("{}.json", sha256.hex()));
    if let Some(listing) = recorded(cache, &record_path) {
        return Ok(listing);
    }
    let rar = rars::ArchiveReader::read_path(path).map_err(|_| NOT_AN_ARCHIVE)?;
    let mut names = Names::new(limits);
    let mut folders = Vec::new();
    let mut files: BTreeMap<TreePath, ()> = BTreeMap::new();
    for member in rar.members() {
        let meta = &member.meta;
        let name = rar_name(meta.name_bytes())?;
        let unix = matches!(meta.attr_source(), rars::AttrSource::Unix);
        if meta.is_redirection || (unix && (meta.file_attr as u32) & TYPE_MASK == SYMLINK) {
            return Err(format!("the archive's {name} is a link, which is refused"));
        }
        if meta.is_encrypted {
            return Err(format!("the archive's {name} is encrypted"));
        }
        if meta.is_split_before || meta.is_split_after {
            return Err(format!(
                "the archive's {name} spans several volumes, which are not supported"
            ));
        }
        let Some(member) = names.add(&name, meta.is_directory, meta.unpacked_size)? else {
            continue;
        };
        if meta.is_directory {
            folders.push(member);
        } else {
            files.insert(member, ());
        }
    }
    names.finish()?;
    let unpacked = rar_unpack(&rar, &files, cache, limits)?;
    store(unpacked, folders, cache, &record_path)
}

/// The paths of a commit's files, by their index in `names`, checked as an
/// archive's are: each a safe path, listed once, within the limits.
pub(crate) fn tree_paths<'a>(
    names: impl IntoIterator<Item = (&'a str, u64)>,
    limits: &Limits,
) -> Result<Vec<(usize, TreePath)>, Failure> {
    let mut checked = Names::new(limits);
    let mut paths = Vec::new();
    for (index, (name, size)) in names.into_iter().enumerate() {
        if let Some(path) = checked.add(name, false, size)? {
            paths.push((index, path));
        }
    }
    checked.finish()?;
    Ok(paths)
}

/// A github_tree's files as the cache keeps them: the record of an unpacked
/// archive, stored as a blob of its own, whose SHA-256 names the files.
pub(crate) fn manifest(files: Vec<(TreePath, Sha256, u32)>) -> Result<Vec<u8>, Failure> {
    let record = UnpackedRecord {
        files: files
            .into_iter()
            .map(|(path, sha256, mode)| UnpackedFile {
                path: path.to_string(),
                sha256,
                mode,
            })
            .collect(),
        folders: Vec::new(),
    };
    serde_json::to_vec(&record).map_err(|error| format!("cannot record the files: {error}"))
}

/// The listing a manifest records, if the cache still holds every file.
pub(crate) fn manifest_listing(blob: &Blob, cache: &Cache) -> Option<Listing> {
    let Blob::File { path, .. } = blob else {
        return None;
    };
    let record: UnpackedRecord = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let mut listing = from_record(&record, cache)?;
    listing.files.sort_by(|a, b| a.path.cmp(&b.path));
    Some(listing)
}

/// The listing of an archive unpacked before, if the cache still holds it.
fn recorded(cache: &Cache, record_path: &Path) -> Option<Listing> {
    cache
        .record::<UnpackedRecord>(record_path)
        .and_then(|record| from_record(&record, cache))
}

/// Stores the files of an unpacked archive in the cache, and records them
/// so the next build does not unpack it again.
fn store(
    unpacked: Unpacked,
    folders: Vec<TreePath>,
    cache: &Cache,
    record_path: &Path,
) -> Result<Listing, Failure> {
    let mut listing = Listing {
        files: Vec::new(),
        folders,
    };
    let mut record = UnpackedRecord {
        files: Vec::new(),
        folders: listing.folders.iter().map(ToString::to_string).collect(),
    };
    for (path, (pending, mode)) in unpacked {
        let blob = cache
            .store(pending, None)
            .map_err(|error| error.to_string())?;
        if let Blob::File { sha256, .. } = &blob {
            record.files.push(UnpackedFile {
                path: path.to_string(),
                sha256: *sha256,
                mode,
            });
        }
        listing.files.push(Member { path, blob, mode });
    }
    // A failure to record only costs unpacking the archive again next time.
    let _ = cache.set_record(record_path, &record);
    Ok(listing)
}

fn from_record(record: &UnpackedRecord, cache: &Cache) -> Option<Listing> {
    let files = record
        .files
        .iter()
        .map(|file| {
            Some(Member {
                path: TreePath::parse(&file.path).ok()?,
                blob: cache.blob(file.sha256)?,
                mode: file.mode,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let folders = record
        .folders
        .iter()
        .map(|folder| TreePath::parse(folder).ok())
        .collect::<Option<Vec<_>>>()?;
    Some(Listing { files, folders })
}

/// A RAR member's path: RAR 1.3 to 4 archives made on DOS or Windows store `\`,
/// which `TreePath::parse_member` turns into `/`.
fn rar_name(raw: &[u8]) -> Result<String, Failure> {
    std::str::from_utf8(raw).map(str::to_owned).map_err(|_| {
        format!(
            "the archive holds a name that is not UTF-8: {}",
            raw.escape_ascii()
        )
    })
}

type Unpacked = BTreeMap<TreePath, (Pending, u32)>;

/// Unpacks the RAR archive's `files` into pending blobs, with their modes.
fn rar_unpack(
    rar: &rars::Archive,
    files: &BTreeMap<TreePath, ()>,
    cache: &Cache,
    limits: &Limits,
) -> Result<Unpacked, Failure> {
    let total = Rc::new(Cell::new(0_u64));
    // The writers are handed to the decoder and dropped by it; each is shared
    // so it can be taken back once everything is unpacked.
    let mut opened: Vec<(TreePath, u32, Rc<RefCell<Limited>>)> = Vec::new();
    let failed = |reason: String| rars::Error::from(io::Error::other(reason));
    rar.extract_to(None, |meta| -> rars::Result<Box<dyn Write>> {
        if meta.is_directory {
            return Ok(Box::new(io::sink()));
        }
        let name = rar_name(meta.name_bytes()).map_err(failed)?;
        let Some(path) = TreePath::parse_member(&name)
            .ok()
            .filter(|path| files.contains_key(path))
        else {
            return Ok(Box::new(io::sink()));
        };
        let mode = match meta.attr_source {
            rars::AttrSource::Unix => permissions(meta.file_attr as u32),
            _ => FILE_MODE,
        };
        let pending = cache.pending().map_err(|error| failed(error.to_string()))?;
        let writer = Rc::new(RefCell::new(Limited {
            inner: pending,
            path: path.clone(),
            written: 0,
            total: Rc::clone(&total),
            limits: *limits,
        }));
        opened.push((path, mode, Rc::clone(&writer)));
        Ok(Box::new(Shared(writer)))
    })
    .map_err(|error| format!("cannot unpack the RAR archive: {error}"))?;
    if opened.len() != files.len() {
        return Err(format!(
            "the RAR archive unpacked {} of its {} files",
            opened.len(),
            files.len()
        ));
    }
    let mut unpacked = Unpacked::new();
    for (path, mode, writer) in opened {
        let Ok(writer) = Rc::try_unwrap(writer) else {
            return Err(format!("the archive's {path} is still being unpacked"));
        };
        unpacked.insert(path, (writer.into_inner().inner, mode));
    }
    Ok(unpacked)
}

/// The most memory a 7z decoder may take for its dictionary or model, in KiB:
/// 7-Zip's largest presets use 1.5 GiB at most, and an archive asking for more
/// is refused before anything is decoded.
const SEVENZ_MEMORY_KIB: usize = 2 * 1024 * 1024;

/// Windows' attribute for links and junctions.
const REPARSE_POINT: u32 = 0x400;
/// 7z's flag that the top 16 bits of the attributes hold a Unix mode.
const UNIX_EXTENSION: u32 = 0x8000;

/// The Unix mode a 7z entry records, if any.
fn sevenz_mode(entry: &sevenz_rust2::ArchiveEntry) -> Option<u32> {
    let attributes = entry.windows_attributes;
    (entry.has_windows_attributes && attributes & UNIX_EXTENSION != 0).then_some(attributes >> 16)
}

/// Why the 7z reader failed, in words.
fn sevenz_failure(error: sevenz_rust2::Error) -> Failure {
    use sevenz_rust2::Error;
    match error {
        Error::BadSignature(_) => NOT_AN_ARCHIVE.into(),
        Error::PasswordRequired | Error::MaybeBadPassword(_) => {
            "the 7z archive is encrypted".into()
        }
        Error::Io(error, _) => error.to_string(),
        Error::UnsupportedCompressionMethod(method) => {
            format!("the 7z archive uses {method}, which is not supported")
        }
        Error::MaxMemLimited { actaul_kb, .. } => format!(
            "the 7z archive needs {} MiB to decode, more than {} MiB",
            actaul_kb / 1024,
            SEVENZ_MEMORY_KIB / 1024
        ),
        other => format!("cannot read the 7z archive: {other}"),
    }
}

/// A 7z archive is unpacked into the cache, as a RAR archive is: its files
/// are usually compressed together (a "solid" archive).
fn sevenz_list(
    path: &Path,
    sha256: Sha256,
    cache: &Cache,
    limits: &Limits,
) -> Result<Listing, Failure> {
    let record_path = PathBuf::from("7z").join(format!("{}.json", sha256.hex()));
    if let Some(listing) = recorded(cache, &record_path) {
        return Ok(listing);
    }
    let file =
        File::open(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let mut reader = sevenz_rust2::ArchiveReader::new_with_memory_limit(
        BufReader::new(file),
        sevenz_rust2::Password::empty(),
        SEVENZ_MEMORY_KIB,
    )
    .map_err(sevenz_failure)?;
    let mut names = Names::new(limits);
    let mut folders = Vec::new();
    let mut files: BTreeMap<TreePath, u32> = BTreeMap::new();
    let archive = reader.archive();
    for (index, entry) in archive.files.iter().enumerate() {
        let name = &entry.name;
        let mode = sevenz_mode(entry);
        let reparse = entry.has_windows_attributes && entry.windows_attributes & REPARSE_POINT != 0;
        if reparse || mode.is_some_and(|mode| mode & TYPE_MASK == SYMLINK) {
            return Err(format!("the archive's {name} is a link, which is refused"));
        }
        if entry.is_anti_item {
            return Err(format!(
                "the archive's {name} marks a deletion, which is not supported"
            ));
        }
        if archive.is_file_encrypted(index) {
            return Err(format!("the archive's {name} is encrypted"));
        }
        let folder = entry.is_directory;
        if !folder && mode.is_some_and(|mode| mode & TYPE_MASK != 0 && mode & TYPE_MASK != REGULAR)
        {
            return Err(format!("the archive's {name} is not a regular file"));
        }
        let Some(member) = names.add(name, folder, entry.size)? else {
            continue;
        };
        if folder {
            folders.push(member);
        } else {
            files.insert(member, mode.map_or(FILE_MODE, permissions));
        }
    }
    names.finish()?;
    let total = Rc::new(Cell::new(0_u64));
    let mut unpacked = Unpacked::new();
    // Every entry is read in order: in a solid archive, one depends on those before it.
    reader
        .for_each_entries(|entry, data| {
            if entry.is_directory {
                return Ok(true);
            }
            let Some((path, mode)) = TreePath::parse_member(&entry.name)
                .ok()
                .and_then(|path| files.get_key_value(&path))
            else {
                // macOS metadata, which is left out; the reader skips its bytes.
                return Ok(true);
            };
            let mut writer = Limited {
                inner: cache.pending().map_err(io::Error::other)?,
                path: path.clone(),
                written: 0,
                total: Rc::clone(&total),
                limits: *limits,
            };
            io::copy(data, &mut writer)?;
            unpacked.insert(path.clone(), (writer.inner, *mode));
            Ok(true)
        })
        .map_err(sevenz_failure)?;
    if unpacked.len() != files.len() {
        return Err(format!(
            "the 7z archive unpacked {} of its {} files",
            unpacked.len(),
            files.len()
        ));
    }
    store(unpacked, folders, cache, &record_path)
}

/// A writer that stops a file, or the archive in all, at its limit.
struct Limited {
    inner: Pending,
    path: TreePath,
    written: u64,
    total: Rc<Cell<u64>>,
    limits: Limits,
}

impl Write for Limited {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let size = buffer.len() as u64;
        self.written += size;
        self.total.set(self.total.get() + size);
        if self.written > *self.limits.archive_member {
            return Err(io::Error::other(format!(
                "{} unpacks to more than limits.archive_member",
                self.path
            )));
        }
        if self.total.get() > *self.limits.archive_total {
            return Err(io::Error::other(
                "the archive unpacks to more than limits.archive_total",
            ));
        }
        self.inner.write_all(buffer)?;
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// A writer the RAR decoder writes through while the archive reader keeps it.
struct Shared<W>(Rc<RefCell<W>>);

impl<W: Write> Write for Shared<W> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.borrow_mut().flush()
    }
}
