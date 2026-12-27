// SPDX-License-Identifier: 0BSD
//! Local folders as sources: `path` with a trailing `/`, placed as an
//! archive is.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::fs;

use support::{Workspace, files, mode, snapshot};

#[test]
fn a_folder_and_a_file_inside_its_place_do_not_collide() {
    let work = Workspace::new();
    work.file("a/b.txt", b"b");
    // The local folder holds no test: placing /toto/a/test beside it is no
    // collision, even where collisions stop the build.
    for packages in [
        "a: {path: a/, unpack: /toto/a, collisions: error}\nt: {inline: hi, to: /toto/a/test, collisions: error}",
        "a:\n  path: a/\n  unpack: /toto/a\n  collisions: error\n  files:\n    /toto/a/test: {inline: hi}",
    ] {
        let _ = fs::remove_dir_all(work.out());
        work.build("posix", packages).unwrap();
        let placed = files(&work.out());
        assert_eq!(placed["toto/a/b.txt"], b"b");
        assert_eq!(placed["toto/a/test"], b"hi");
    }
    assert!(
        !work
            .notices
            .0
            .lock()
            .unwrap()
            .iter()
            .any(|notice| notice.contains("replace")),
        "{:?}",
        work.notices.0.lock().unwrap()
    );
}

#[test]
fn a_file_the_folder_also_holds_follows_the_collision_policy() {
    let work = Workspace::new();
    work.file("a/test", b"from the folder");
    let error = work.fails(
        "posix",
        "a: {path: a/, unpack: /toto/a, collisions: error}\nt: {inline: hi, to: /toto/a/test, collisions: error}",
    );
    assert!(error.contains("/toto/a/test"), "{error}");
    work.build(
        "posix",
        "a: {path: a/, unpack: /toto/a}\nt: {inline: hi, to: /toto/a/test}",
    )
    .unwrap();
    assert_eq!(files(&work.out())["toto/a/test"], b"hi");
    let notices = work.notices.0.lock().unwrap();
    assert!(
        notices.iter().any(|notice| notice.contains("/toto/a/test")),
        "{notices:?}"
    );
}

#[test]
fn a_folder_places_everything_it_holds() {
    let work = Workspace::new();
    work.file("d/a.txt", b"a");
    work.file("d/.hidden", b"h");
    work.file("d/._a.txt", b"apple");
    work.file("d/.DS_Store", b"ds");
    work.file("d/sub/b.txt", b"b");
    fs::create_dir_all(work.dir.path().join("d/empty")).unwrap();
    work.build("posix", "a: {path: d/, unpack: /x}").unwrap();
    let tree = snapshot(&work.out());
    let paths: Vec<&str> = tree.keys().map(String::as_str).collect();
    assert_eq!(
        paths,
        [
            "x",
            "x/.DS_Store",
            "x/._a.txt",
            "x/.hidden",
            "x/a.txt",
            "x/empty",
            "x/sub",
            "x/sub/b.txt"
        ]
    );
    assert_eq!(tree["x/a.txt"], (Some(b"a".to_vec()), mode(0o644)));
    assert_eq!(tree["x/empty"], (None, mode(0o755)));
}

#[cfg(unix)]
#[test]
fn a_folder_keeps_executables_and_refuses_links() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let work = Workspace::new();
    let run = work.file("d/run.sh", b"#!/bin/sh\n");
    fs::set_permissions(&run, fs::Permissions::from_mode(0o700)).unwrap();
    work.build("posix", "a: {path: d/, unpack: /}").unwrap();
    assert_eq!(
        snapshot(&work.out())["run.sh"],
        (Some(b"#!/bin/sh\n".to_vec()), 0o755)
    );
    let work = Workspace::new();
    work.file("d/a.txt", b"a");
    symlink("a.txt", work.dir.path().join("d/link")).unwrap();
    let error = work.fails("posix", "a: {path: d/, unpack: /}");
    assert!(error.contains("is a link or a special file"), "{error}");
}

#[test]
fn a_folder_is_extracted_split_or_taken_from() {
    let work = Workspace::new();
    work.file("d/apps/tool/boot.dol", b"dol");
    work.file("d/apps/tool/meta.xml", b"<app/>");
    work.file("d/readme.txt", b"hi");
    work.build(
        "posix",
        "e: {path: d/, extract: {'**/*.xml': /xml/}}\nf: {path: d/, folder: {from: 'apps/*', to: /apps/t/}}\nm: {path: d/, member: readme.txt, to: /r.txt}",
    )
    .unwrap();
    let placed = files(&work.out());
    let paths: Vec<&str> = placed.keys().map(String::as_str).collect();
    assert_eq!(
        paths,
        [
            "apps/t/boot.dol",
            "apps/t/meta.xml",
            "r.txt",
            "xml/apps/tool/meta.xml"
        ]
    );
}

#[test]
fn a_changed_folder_places_its_new_files() {
    let work = Workspace::new();
    work.file("d/a.txt", b"one");
    work.build("posix", "a: {path: d/, unpack: /}").unwrap();
    fs::remove_dir_all(work.out()).unwrap();
    work.file("d/a.txt", b"two");
    work.file("d/b.txt", b"new");
    work.build("posix", "a: {path: d/, unpack: /}").unwrap();
    let placed = files(&work.out());
    assert_eq!(placed["a.txt"], b"two");
    assert_eq!(placed["b.txt"], b"new");
}

#[test]
fn a_folder_is_named_with_a_trailing_slash_and_nothing_else() {
    let work = Workspace::new();
    work.file("d/a.txt", b"a");
    let error = work.fails("posix", "a: {path: d/, to: /a}");
    assert!(error.contains("a folder holds several files"), "{error}");
    let sha = "0".repeat(64);
    let error = work.fails(
        "posix",
        &format!("a: {{path: d/, sha256: '{sha}', unpack: /}}"),
    );
    assert!(error.contains("takes no sha256"), "{error}");
    let error = work.fails("posix", "a: {path: d/a.txt/, unpack: /}");
    assert!(error.contains("is not a folder"), "{error}");
    let error = work.fails("posix", "a: {files: {/x: {path: d/}}}");
    assert!(error.contains("a file's source is one file"), "{error}");
    let error = work.fails("posix", "a: {path: d, unpack: /}");
    assert!(error.contains("cannot read"), "{error}");
}

// Windows itself cannot store a?.txt.
#[cfg(unix)]
#[test]
fn a_folder_s_names_are_checked_against_the_profile() {
    let work = Workspace::new();
    work.file("d/a?.txt", b"a");
    let error = work.fails("fat32", "a: {path: d/, unpack: /}");
    assert!(error.contains("FAT32 cannot store"), "{error}");
}
