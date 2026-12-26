// SPDX-License-Identifier: 0BSD
//! Archives and placements, through whole builds: what is refused, and where
//! files go.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::io::{Cursor, Write};

use rars::{ArchiveVersion, Builder};
use sevenz_rust2::{
    ArchiveEntry, ArchiveWriter, EncoderMethod, Password, SourceReader,
    encoder_options::AesEncoderOptions,
};
use support::{Workspace, files, mode, snapshot, zip};
use zip::{ZipWriter, write::SimpleFileOptions};

fn rar(build: impl FnOnce(&mut Builder)) -> Vec<u8> {
    let mut builder = Builder::new(ArchiveVersion::Rar50).solid(true);
    build(&mut builder);
    builder.to_bytes().unwrap()
}

fn add(builder: &mut Builder, name: &str, bytes: &[u8], mode: Option<u32>) {
    builder
        .add_bytes(name.as_bytes().to_vec(), bytes.to_vec(), None, mode)
        .unwrap();
}

// ---- Paths that would leave the tree ----

#[test]
fn zip_slip_is_refused() {
    for name in [
        "../evil",
        "a/../../evil",
        "/etc/evil",
        "C:/evil",
        "a\\..\\..\\evil",
    ] {
        let work = Workspace::new();
        work.file("a.zip", &zip(&[("ok", b"1"), (name, b"x")]));
        let error = work.fails("posix", "a: {path: a.zip, unpack: /}");
        assert!(error.contains("unsafe path"), "{name}: {error}");
        assert!(!work.dir.path().parent().unwrap().join("evil").exists());
    }
}

/// RAR 5 builders refuse unsafe names, so one is written under a safe name of
/// the same length, then renamed in the header, whose CRC is made again.
fn rename_in_rar(mut bytes: Vec<u8>, from: &[u8], to: &[u8]) -> Vec<u8> {
    assert_eq!(from.len(), to.len());
    let vint = |bytes: &[u8], at: &mut usize| {
        let mut value = 0_u64;
        let mut shift = 0;
        loop {
            let byte = bytes[*at];
            *at += 1;
            value |= u64::from(byte & 0x7f) << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                return value as usize;
            }
        }
    };
    let mut block = 8;
    while block < bytes.len() {
        let mut at = block + 4;
        let size = vint(&bytes, &mut at);
        let header = block + 4..at + size;
        let mut field = at;
        let _kind = vint(&bytes, &mut field);
        let flags = vint(&bytes, &mut field);
        if flags & 1 != 0 {
            vint(&bytes, &mut field);
        }
        let data = if flags & 2 != 0 {
            vint(&bytes, &mut field)
        } else {
            0
        };
        if let Some(found) = bytes[header.clone()]
            .windows(from.len())
            .position(|window| window == from)
        {
            let start = header.start + found;
            bytes[start..start + to.len()].copy_from_slice(to);
            let crc = crc32(&bytes[header.clone()]);
            bytes[block..block + 4].copy_from_slice(&crc.to_le_bytes());
            return bytes;
        }
        block = header.end + data;
    }
    panic!("the name is not in the archive");
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0_u32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

#[test]
fn rar_traversal_is_refused() {
    let work = Workspace::new();
    let archive = rar(|b| {
        add(b, "ok", b"1", None);
        add(b, "xx/evil", b"x", None);
    });
    work.file("a.rar", &rename_in_rar(archive, b"xx/evil", b"../evil"));
    let error = work.fails("posix", "a: {path: a.rar, unpack: /}");
    assert!(error.contains("unsafe path \"../evil\""), "{error}");
}

// ---- Links, encryption and limits ----

#[test]
fn zip_symlinks_are_refused() {
    let work = Workspace::new();
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .start_file("ok", SimpleFileOptions::default())
        .unwrap();
    writer.write_all(b"1").unwrap();
    writer
        .add_symlink("link", "/etc/passwd", SimpleFileOptions::default())
        .unwrap();
    work.file("a.zip", &writer.finish().unwrap().into_inner());
    let error = work.fails("posix", "a: {path: a.zip, unpack: /}");
    assert!(
        error.contains("link is a link, which is refused"),
        "{error}"
    );
}

#[test]
fn rar_symlinks_are_refused() {
    let work = Workspace::new();
    work.file(
        "a.rar",
        &rar(|b| {
            add(b, "ok", b"1", None);
            b.add_unix_symlink(b"link".to_vec(), b"/etc/passwd".to_vec(), false, None, None)
                .unwrap();
        }),
    );
    let error = work.fails("posix", "a: {path: a.rar, unpack: /}");
    assert!(
        error.contains("link is a link, which is refused"),
        "{error}"
    );
}

#[test]
fn encrypted_rar_members_are_refused() {
    let work = Workspace::new();
    let archive = {
        let mut builder = Builder::new(ArchiveVersion::Rar50);
        add(&mut builder, "secret", b"1", None);
        builder
            .set_entry_encryption(b"secret", Some(b"password".to_vec()), None)
            .unwrap();
        builder.to_bytes().unwrap()
    };
    work.file("a.rar", &archive);
    let error = work.fails("posix", "a: {path: a.rar, unpack: /}");
    assert!(error.contains("secret is encrypted"), "{error}");
}

#[test]
fn archive_limits_are_kept() {
    let work = Workspace::new();
    work.file("a.zip", &zip(&[("big", &[0; 100]), ("small", b"1")]));
    let error = work
        .build_limited(
            "limits: {archive_member: 99}",
            "a: {path: a.zip, unpack: /}",
        )
        .unwrap_err()
        .to_string();
    assert!(error.contains("limits.archive_member"), "{error}");
    let error = work
        .build_limited(
            "limits: {archive_total: 100}",
            "a: {path: a.zip, unpack: /}",
        )
        .unwrap_err()
        .to_string();
    assert!(error.contains("limits.archive_total"), "{error}");
    work.build_limited(
        "limits: {archive_total: 101}",
        "a: {path: a.zip, unpack: /}",
    )
    .unwrap();
}

#[test]
fn rar_limits_are_kept() {
    let work = Workspace::new();
    work.file("a.rar", &rar(|b| add(b, "big", &[0; 100], None)));
    let error = work
        .build_limited(
            "limits: {archive_member: 50}",
            "a: {path: a.rar, unpack: /}",
        )
        .unwrap_err()
        .to_string();
    assert!(error.contains("limits.archive_member"), "{error}");
}

#[test]
fn inline_xz_is_bounded_by_the_member_limit() {
    let work = Workspace::new();
    // 64 KiB of zeros, xz-compressed: `head -c 65536 /dev/zero | xz | base64`.
    let mut compressed = Vec::new();
    {
        let mut writer =
            lzma_rust2::XzWriter::new(&mut compressed, lzma_rust2::XzOptions::default()).unwrap();
        writer.write_all(&[0; 65_536]).unwrap();
        writer.finish().unwrap();
    }
    use base64::Engine;
    let encoded = base64::engine::general_purpose::STANDARD.encode(compressed);
    let package = format!("a: {{inline_xz: {encoded}, to: /zeros}}");
    let error = work
        .build_limited("limits: {archive_member: 1 KiB}", &package)
        .unwrap_err()
        .to_string();
    assert!(error.contains("1024-byte limit"), "{error}");
    work.build_limited("limits: {archive_member: 64 KiB}", &package)
        .unwrap();
    assert_eq!(files(&work.out())["zeros"].len(), 65_536);
}

// ---- What an archive must hold ----

#[test]
fn an_archive_lists_each_path_once() {
    let work = Workspace::new();
    work.file("a.zip", &zip(&[("a/b", b"1"), ("a\\b", b"2")]));
    let error = work.fails("posix", "a: {path: a.zip, unpack: /}");
    assert!(error.contains("lists /a/b twice"), "{error}");
}

#[test]
fn an_archive_holds_files() {
    let work = Workspace::new();
    work.file("a.zip", &zip(&[("empty/", b"")]));
    let error = work.fails("posix", "a: {path: a.zip, unpack: /}");
    assert!(error.contains("holds no files"), "{error}");
    work.file("b.zip", b"not an archive");
    let error = work.fails("posix", "b: {path: b.zip, unpack: /}");
    assert!(
        error.contains("expected a zip, RAR or 7z archive"),
        "{error}"
    );
}

#[test]
fn macos_metadata_is_left_out() {
    let work = Workspace::new();
    work.file(
        "a.zip",
        &zip(&[("a", b"1"), ("__MACOSX/._a", b"x"), ("dir/._b", b"x")]),
    );
    work.build("posix", "a: {path: a.zip, unpack: /}").unwrap();
    assert_eq!(files(&work.out()).keys().collect::<Vec<_>>(), ["a"]);
}

// ---- RAR ----

#[test]
fn rar_archives_unpack_with_modes_and_folders() {
    let work = Workspace::new();
    work.file(
        "a.rar",
        &rar(|b| {
            b.add_directory(b"empty".to_vec(), None, Some(0o755))
                .unwrap();
            add(b, "bin/run", b"#!/bin/sh\n", Some(0o100_755));
            add(b, "dos\\file.txt", b"dos", None);
        }),
    );
    work.build("posix", "a: {path: a.rar, unpack: /x}").unwrap();
    let tree = snapshot(&work.out());
    assert_eq!(
        tree["x/bin/run"],
        (Some(b"#!/bin/sh\n".to_vec()), mode(0o755))
    );
    assert_eq!(tree["x/dos/file.txt"], (Some(b"dos".to_vec()), mode(0o644)));
    assert_eq!(tree["x/empty"], (None, mode(0o755)));
    // The second build reads the unpacked files from the cache's record.
    std::fs::remove_dir_all(work.out()).unwrap();
    work.build("posix", "a: {path: a.rar, unpack: /x}").unwrap();
    assert_eq!(snapshot(&work.out()), tree);
}

#[test]
fn a_member_comes_from_a_rar_or_a_zip() {
    let work = Workspace::new();
    work.file("a.rar", &rar(|b| add(b, "in/one", b"rar", None)));
    work.file("b.zip", &zip(&[("in/two", b"zip")]));
    work.build(
        "posix",
        "a: {path: a.rar, member: in/one, to: /one}\nb:\n  files:\n    /two: {path: b.zip, member: in/two}",
    )
    .unwrap();
    let files = files(&work.out());
    assert_eq!(files["one"], b"rar");
    assert_eq!(files["two"], b"zip");
    std::fs::remove_dir_all(work.out()).unwrap();
    let error = work.fails("posix", "a: {path: a.rar, member: in/three, to: /x}");
    assert!(error.contains("holds no file in/three"), "{error}");
}

// ---- 7z ----

/// 7z's flag that the top 16 bits of an entry's attributes hold a Unix mode.
const UNIX_EXTENSION: u32 = 0x8000;

/// A 7z entry: its name, its bytes (none for a folder) and its Unix mode.
type Entry7z<'a> = (&'a str, Option<&'a [u8]>, Option<u32>);

/// A 7z archive, solid: its files are compressed together.
fn sevenz(entries: &[Entry7z<'_>]) -> Vec<u8> {
    sevenz_with(entries, |_| {})
}

fn sevenz_with(
    entries: &[Entry7z<'_>],
    setup: impl FnOnce(&mut ArchiveWriter<Cursor<Vec<u8>>>),
) -> Vec<u8> {
    let mut writer = ArchiveWriter::new(Cursor::new(Vec::new())).unwrap();
    setup(&mut writer);
    let mut files = Vec::new();
    let mut readers = Vec::new();
    for (name, bytes, mode) in entries {
        let mut entry = match bytes {
            Some(_) => ArchiveEntry::new_file(name),
            None => ArchiveEntry::new_directory(name),
        };
        if let Some(mode) = mode {
            entry.has_windows_attributes = true;
            entry.windows_attributes |= UNIX_EXTENSION | (mode << 16);
        }
        match bytes {
            Some(bytes) => {
                files.push(entry);
                readers.push(SourceReader::new(*bytes));
            }
            None => {
                writer.push_archive_entry(entry, None::<&[u8]>).unwrap();
            }
        }
    }
    writer.push_archive_entries(files, readers).unwrap();
    writer.finish().unwrap().into_inner()
}

#[test]
fn sevenz_archives_unpack_with_modes_and_folders() {
    let work = Workspace::new();
    work.file(
        "a.7z",
        &sevenz(&[
            ("empty", None, Some(0o040_755)),
            ("bin/run", Some(b"#!/bin/sh\n"), Some(0o100_755)),
            ("dos\\file.txt", Some(b"dos"), None),
            ("nothing", Some(b""), None),
        ]),
    );
    work.build("posix", "a: {path: a.7z, unpack: /x}").unwrap();
    let tree = snapshot(&work.out());
    assert_eq!(
        tree["x/bin/run"],
        (Some(b"#!/bin/sh\n".to_vec()), mode(0o755))
    );
    assert_eq!(tree["x/dos/file.txt"], (Some(b"dos".to_vec()), mode(0o644)));
    assert_eq!(tree["x/nothing"], (Some(Vec::new()), mode(0o644)));
    assert_eq!(tree["x/empty"], (None, mode(0o755)));
    // The second build reads the unpacked files from the cache's record.
    std::fs::remove_dir_all(work.out()).unwrap();
    work.build("posix", "a: {path: a.7z, unpack: /x}").unwrap();
    assert_eq!(snapshot(&work.out()), tree);
}

#[test]
fn a_member_comes_from_a_7z() {
    let work = Workspace::new();
    work.file(
        "a.7z",
        &sevenz(&[("in/one", Some(b"7z"), None), ("in/two", Some(b"2"), None)]),
    );
    work.build("posix", "a: {path: a.7z, member: in/two, to: /two}")
        .unwrap();
    assert_eq!(files(&work.out())["two"], b"2");
}

#[test]
fn sevenz_traversal_is_refused() {
    let work = Workspace::new();
    work.file("a.7z", &sevenz(&[("../evil", Some(b"x"), None)]));
    let error = work.fails("posix", "a: {path: a.7z, unpack: /}");
    assert!(error.contains("unsafe path"), "{error}");
}

#[test]
fn sevenz_symlinks_are_refused() {
    let work = Workspace::new();
    work.file(
        "a.7z",
        &sevenz(&[
            ("ok", Some(b"1"), None),
            ("link", Some(b"/etc/passwd"), Some(0o120_777)),
        ]),
    );
    let error = work.fails("posix", "a: {path: a.7z, unpack: /}");
    assert!(
        error.contains("link is a link, which is refused"),
        "{error}"
    );
}

#[test]
fn encrypted_sevenz_archives_are_refused() {
    let encrypted = |names: bool| {
        sevenz_with(&[("secret", Some(b"1"), None)], |writer| {
            writer.set_content_methods(vec![
                AesEncoderOptions::new(Password::from("password")).into(),
                EncoderMethod::LZMA2.into(),
            ]);
            writer.set_encrypt_header(names);
        })
    };
    let work = Workspace::new();
    work.file("a.7z", &encrypted(false));
    let error = work.fails("posix", "a: {path: a.7z, unpack: /}");
    assert!(error.contains("secret is encrypted"), "{error}");
    let work = Workspace::new();
    work.file("a.7z", &encrypted(true));
    let error = work.fails("posix", "a: {path: a.7z, unpack: /}");
    assert!(error.contains("the 7z archive is encrypted"), "{error}");
}

#[test]
fn sevenz_limits_are_kept() {
    let work = Workspace::new();
    work.file(
        "a.7z",
        &sevenz(&[("big", Some(&[0; 100]), None), ("small", Some(b"1"), None)]),
    );
    let error = work
        .build_limited("limits: {archive_member: 99}", "a: {path: a.7z, unpack: /}")
        .unwrap_err()
        .to_string();
    assert!(error.contains("limits.archive_member"), "{error}");
    let error = work
        .build_limited("limits: {archive_total: 100}", "a: {path: a.7z, unpack: /}")
        .unwrap_err()
        .to_string();
    assert!(error.contains("limits.archive_total"), "{error}");
}

// ---- Placements ----

#[test]
fn extract_places_what_its_globs_match() {
    let work = Workspace::new();
    work.file(
        "a.zip",
        &zip(&[
            ("pkg-1.0/data/x/y", b"y"),
            ("pkg-1.0/data/empty/", b""),
            ("pkg-1.0/boot.bin", b"boot"),
            ("pkg-1.0/README", b"readme"),
        ]),
    );
    work.build(
        "posix",
        "a: {path: a.zip, extract: {'*/data/**': /data/, '*/*.bin': /payloads/}}",
    )
    .unwrap();
    let tree = snapshot(&work.out());
    let paths: Vec<&str> = tree.keys().map(String::as_str).collect();
    assert_eq!(
        paths,
        [
            "data",
            "data/empty",
            "data/x",
            "data/x/y",
            "payloads",
            "payloads/boot.bin"
        ]
    );
}

#[test]
fn extract_refuses_a_glob_that_matches_nothing() {
    let work = Workspace::new();
    work.file("a.zip", &zip(&[("a", b"1")]));
    let error = work.fails("posix", "a: {path: a.zip, extract: {'a': /, '*.bin': /p/}}");
    assert!(error.contains("\"*.bin\" matches no file"), "{error}");
}

#[test]
fn extract_refuses_two_globs_on_one_file() {
    let work = Workspace::new();
    work.file("a.zip", &zip(&[("a/b", b"1")]));
    let error = work.fails(
        "posix",
        "a: {path: a.zip, extract: {'a/**': /x/, '**/b': /y/}}",
    );
    assert!(error.contains("matches both"), "{error}");
}

#[test]
fn folder_takes_one_folder() {
    let work = Workspace::new();
    work.file(
        "a.zip",
        &zip(&[
            ("release/apps/tool/boot.dol", b"dol"),
            ("release/apps/tool/data/", b""),
            ("release/README", b"readme"),
        ]),
    );
    work.build(
        "posix",
        "a: {path: a.zip, folder: {from: '*/apps/tool', to: /apps/tool/}}",
    )
    .unwrap();
    let paths: Vec<String> = snapshot(&work.out()).into_keys().collect();
    assert_eq!(
        paths,
        ["apps", "apps/tool", "apps/tool/boot.dol", "apps/tool/data"]
    );
    std::fs::remove_dir_all(work.out()).unwrap();
    let error = work.fails("posix", "a: {path: a.zip, folder: {from: '**', to: /x/}}");
    assert!(error.contains("matches several folders"), "{error}");
    let error = work.fails("posix", "a: {path: a.zip, folder: {from: 'nope', to: /x/}}");
    assert!(error.contains("matches no folder"), "{error}");
}

// ---- Collisions ----

#[test]
fn collisions_follow_the_policy() {
    let work = Workspace::new();
    work.build(
        "posix",
        "a: {inline_b64: MQ==, to: /f}\nb: {inline_b64: Mg==, to: /f, collisions: overwrite}",
    )
    .unwrap();
    assert_eq!(files(&work.out())["f"], b"2");
    let notices = work.notices.0.lock().unwrap().clone();
    assert_eq!(notices, ["t: b replaces a's /f"]);

    let work = Workspace::new();
    work.build(
        "posix",
        "a: {inline_b64: MQ==, to: /f}\nb: {inline_b64: Mg==, to: /f, collisions: keep_first}",
    )
    .unwrap();
    assert_eq!(files(&work.out())["f"], b"1");

    let work = Workspace::new();
    let error = work.fails(
        "posix",
        "a: {inline_b64: MQ==, to: /f, collisions: error}\nb: {inline_b64: Mg==, to: /f, collisions: error}",
    );
    assert!(error.contains("a and b both place /f"), "{error}");
    assert!(error.starts_with("t › b"), "{error}");
    // Identical files are fine under error.
    work.build(
        "posix",
        "a: {inline_b64: MQ==, to: /f}\nb: {inline_b64: MQ==, to: /f, collisions: error}",
    )
    .unwrap();
}

#[test]
fn case_matters_on_posix_only() {
    let work = Workspace::new();
    let packages = "a: {inline_b64: MQ==, to: /Boot.ini}\nb: {inline_b64: Mg==, to: /boot.INI, collisions: error}";
    match work.build("posix", packages) {
        Ok(_) => assert_eq!(files(&work.out()).len(), 2),
        // The folder the test runs in may ignore case, as macOS's usually does.
        Err(error) => assert!(error.to_string().contains("ignores case"), "{error}"),
    }
    let work = Workspace::new();
    let error = work.fails("fat32", packages);
    assert!(error.contains("both place"), "{error}");
}

#[test]
fn one_package_never_places_a_path_twice() {
    let work = Workspace::new();
    work.file("a.zip", &zip(&[("f", b"1")]));
    let error = work.fails(
        "posix",
        "a:\n  path: a.zip\n  unpack: /\n  collisions: overwrite\n  files:\n    /f: {inline_b64: Mg==}",
    );
    assert!(error.contains("a places two files at /f"), "{error}");
}

#[test]
fn a_path_is_a_file_or_a_folder() {
    let work = Workspace::new();
    let error = work.fails(
        "posix",
        "a: {inline_b64: MQ==, to: /x}\nb: {inline_b64: Mg==, to: /x/y}",
    );
    assert!(error.contains("needs /x to be a folder"), "{error}");
}

#[test]
fn archive_paths_are_checked_against_the_profile() {
    // Windows itself cannot store a:b, whatever the profile.
    if cfg!(unix) {
        let work = Workspace::new();
        work.file("a.zip", &zip(&[("a:b", b"1"), ("con.txt", b"2")]));
        work.build("posix", "a: {path: a.zip, unpack: /}").unwrap();
    }
    let work = Workspace::new();
    work.file("a.zip", &zip(&[("a:b", b"1")]));
    let error = work.fails("fat32", "a: {path: a.zip, unpack: /}");
    assert!(error.contains("FAT32 cannot store"), "{error}");
}

#[test]
fn local_files_are_checked_against_their_sha256() {
    let work = Workspace::new();
    work.file("f", b"hello");
    let wrong = "ff00000000000000000000000000000000000000000000000000000000000000";
    let error = work.fails("posix", &format!("a: {{path: f, sha256: {wrong}, to: /f}}"));
    assert!(error.contains("does not match its SHA-256"), "{error}");
    let right = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
    work.build("posix", &format!("a: {{path: f, sha256: {right}, to: /f}}"))
        .unwrap();
}

#[test]
fn text_files_take_their_line_ends() {
    let work = Workspace::new();
    work.build(
        "posix",
        "a:\n  files:\n    /lf: {inline: \"a\\nb\\n\"}\n    /crlf: {inline: \"a\\nb\\n\", newline: crlf}",
    )
    .unwrap();
    let files = files(&work.out());
    assert_eq!(files["lf"], b"a\nb\n");
    assert_eq!(files["crlf"], b"a\r\nb\r\n");
}

// ---- What the cache records of zips ----

#[test]
fn zip_members_are_hashed_once_and_checked_against_the_record() {
    let work = Workspace::new();
    work.file(
        "a.zip",
        &zip(&[("a.txt", b"a"), ("b/", b""), ("b/c.txt", b"c")]),
    );
    let packages = "a: {path: a.zip, unpack: /}";
    work.build("posix", packages).unwrap();
    let records = work.cache.root().join("zip");
    let found: Vec<_> = std::fs::read_dir(&records)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    let [record] = &found[..] else {
        panic!("one record expected in {}", records.display());
    };
    let mut members: serde_json::Value =
        serde_json::from_slice(&std::fs::read(record).unwrap()).unwrap();
    assert_eq!(members["members"].as_object().unwrap().len(), 2);

    // A record that lies is caught when the member is copied.
    for sha256 in members["members"].as_object_mut().unwrap().values_mut() {
        *sha256 = "00".repeat(32).into();
    }
    std::fs::write(record, serde_json::to_vec(&members).unwrap()).unwrap();
    std::fs::remove_dir_all(work.out()).unwrap();
    let error = work.fails("posix", packages);
    assert!(
        error.contains("differs from what the cache recorded"),
        "{error}"
    );

    // `cache verify` drops the records, which the next build writes again.
    work.cache.verify().unwrap();
    assert!(!records.exists());
    work.build("posix", packages).unwrap();
    assert!(record.is_file());
}
