// SPDX-License-Identifier: 0BSD
//! `examples/switch-basic.yaml`, built offline from a cache seeded with small
//! archives shaped like the real releases, stored under the real hashes: the
//! cache trusts its names.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    collections::BTreeMap,
    fs,
    io::{Cursor, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

use tempfile::TempDir;
use zip::{ZipWriter, write::SimpleFileOptions};

const EXAMPLE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../examples/switch-basic.yaml"
);

/// An entry of a fixture archive: a folder ends with `/`.
type Entry<'a> = (&'a str, &'a [u8]);

fn zip(entries: &[Entry<'_>]) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in entries {
        if name.ends_with('/') {
            writer
                .add_directory(*name, SimpleFileOptions::default().unix_permissions(0o755))
                .unwrap();
        } else {
            let mode = if name.ends_with(".sh") { 0o755 } else { 0o644 };
            writer
                .start_file(*name, SimpleFileOptions::default().unix_permissions(mode))
                .unwrap();
            writer.write_all(bytes).unwrap();
        }
    }
    writer.finish().unwrap().into_inner()
}

/// The fixtures, by the real SHA-256 of the file each stands for.
fn fixtures() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        (
            "1620efbe44ac8a5544457fbfdf77f4aedb15fc24f11b8893ad0c16dc5ad52146",
            zip(&[
                ("atmosphere/", b""),
                ("atmosphere/contents/", b""),
                ("atmosphere/flags/", b""),
                ("atmosphere/package3", b"package3"),
                ("atmosphere/stratosphere.romfs", b"romfs"),
                ("hbmenu.nro", b"hbmenu"),
                ("switch/", b""),
                ("switch/daybreak.nro", b"daybreak"),
                ("switch/haze.nro", b"haze"),
                ("switch/reboot_to_payload.nro", b"reboot"),
            ]),
        ),
        (
            "db98505aa13e53f84db5e32f1c5be6fe14172ac2604f2a88102da685cf565f7a",
            b"fusee".to_vec(),
        ),
        (
            "879d539350d830c6afb4d8f6baf5a7c604dc63c162899074e38441a663a47cf7",
            zip(&[
                ("bootloader/ini/", b""),
                ("bootloader/payloads/", b""),
                ("bootloader/res/icon_payload.bmp", b"icon"),
                ("bootloader/res/icon_switch.bmp", b"icon"),
                ("bootloader/sys/nyx.bin", b"nyx"),
                ("bootloader/update.bin", b"update"),
                ("hekate_ctcaer_6.5.6.bin", b"hekate"),
            ]),
        ),
        (
            "08f1a17a588caabd06cddb7d6342284589ddba253e23745ab03a27c3e2ec4685",
            b"[config]\nautoboot=0\n".to_vec(),
        ),
        (
            "f012711e9c027d5aef4110eeab44d073b57817841c9b0331d720e14fd554b423",
            zip(&[
                ("bootloader/res/emu_boot.bmp", b"emu"),
                ("bootloader/res/stock_boot.bmp", b"stock"),
                ("bootloader/res/sys_cfw_boot.bmp", b"cfw"),
            ]),
        ),
        (
            "51c031bbde08df34bd8ebc859b9bb8b635cd406d9fb57f83f17b25b88fdc04b1",
            b"127.0.0.1 *nintendo*\n".to_vec(),
        ),
        (
            "41011c1d018ca359dca6bd52b460cf5e52fb38d574b028958b876967cb13f577",
            zip(&[
                ("bootloader/payloads/Lockpick_RCM_Pro.bin", b"lockpick"),
                ("config/lockpick_rcm_pro/config.ini", b"[lockpick]\n"),
            ]),
        ),
        (
            "1f136a006a60877e5cbf08fe787548ca2c4c980e3cd77fda2b58526fb3c5b528",
            zip(&[
                ("nx2/switch/sphaira/sphaira.nro", b"sphaira-nx2"),
                ("switch/sphaira/sphaira.nro", b"sphaira"),
                ("config/sphaira/plugins/video.plugin", b"video"),
            ]),
        ),
        (
            "089ecb8c951fbfdf892123e229dda7a3412633faddcab7a5f67b261bee945b81",
            zip(&[
                ("atmosphere/contents/420000000000000B/exefs.nsp", b"exefs"),
                ("atmosphere/contents/420000000000000B/flags/boot2.flag", b""),
                ("atmosphere/contents/420000000000000B/toolbox.json", b"{}"),
                ("switch/.overlays/sys-patch-overlay.ovl", b"overlay"),
                ("switch/.overlays/run.sh", b"#!/bin/sh\n"),
            ]),
        ),
        (
            "0ce5c67e93983f14161148b8796726ebf6b4f86ffb77b49b842fe017c7e5fd14",
            b"90dns".to_vec(),
        ),
    ]
}

/// A cache holding every fixture.
fn seeded_cache() -> TempDir {
    let cache = TempDir::new().unwrap();
    for (hex, bytes) in fixtures() {
        let folder = cache.path().join("blobs").join(&hex[..2]);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(hex), bytes).unwrap();
    }
    cache
}

fn parm(cache: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_parm"))
        .args(args)
        .env("PARMENTIER_CACHE", cache)
        .env_remove("GITHUB_TOKEN")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn succeeds(output: &Output) {
    assert!(
        output.status.success(),
        "parm failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A path's permission bits, or 0 where the system keeps none (Windows).
fn mode_of(metadata: &fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        metadata.permissions().mode() & 0o7777
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        0
    }
}

/// `mode` as a snapshot reads it on this system: 0 where none is kept.
fn mode(mode: u32) -> u32 {
    if cfg!(unix) { mode } else { 0 }
}

/// Every path under `root`, with a file's bytes (none for a folder) and its mode.
/// `path` under `root`, with `/` between its parts on every system.
fn relative(path: &Path, root: &Path) -> String {
    let parts: Vec<_> = path
        .strip_prefix(root)
        .unwrap()
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect();
    parts.join("/")
}

fn snapshot(root: &Path) -> BTreeMap<String, (Option<Vec<u8>>, u32)> {
    let mut snapshot = BTreeMap::new();
    let mut pending = vec![root.to_owned()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let metadata = fs::symlink_metadata(&path).unwrap();
            let relative = relative(&path, root);
            let mode = mode_of(&metadata);
            if metadata.is_dir() {
                pending.push(path);
                snapshot.insert(relative, (None, mode));
            } else {
                assert!(metadata.is_file(), "{relative} is not a file");
                snapshot.insert(relative, (Some(fs::read(&path).unwrap()), mode));
            }
        }
    }
    snapshot
}

fn build(cache: &Path, out: &Path) {
    succeeds(&parm(
        cache,
        &[
            "build",
            EXAMPLE,
            "-o",
            out.to_str().unwrap(),
            "--target",
            "sd",
            "--offline",
        ],
    ));
}

#[test]
fn builds_offline_from_the_cache() {
    let cache = seeded_cache();
    let work = TempDir::new().unwrap();
    let out = work.path().join("sd");
    build(cache.path(), &out);
    let tree = snapshot(&out);
    let files: Vec<&str> = tree
        .iter()
        .filter(|(_, (bytes, _))| bytes.is_some())
        .map(|(path, _)| path.as_str())
        .collect();
    assert_eq!(
        files,
        [
            "atmosphere/contents/420000000000000B/exefs.nsp",
            "atmosphere/contents/420000000000000B/flags/boot2.flag",
            "atmosphere/contents/420000000000000B/toolbox.json",
            "atmosphere/hosts/emummc.txt",
            "atmosphere/hosts/sysmmc.txt",
            "atmosphere/package3",
            "atmosphere/stratosphere.romfs",
            "bootloader/hekate_ipl.ini",
            "bootloader/payloads/Lockpick_RCM_Pro.bin",
            "bootloader/payloads/fusee.bin",
            "bootloader/res/emu_boot.bmp",
            "bootloader/res/icon_payload.bmp",
            "bootloader/res/icon_switch.bmp",
            "bootloader/res/stock_boot.bmp",
            "bootloader/res/sys_cfw_boot.bmp",
            "bootloader/sys/nyx.bin",
            "bootloader/update.bin",
            "config/lockpick_rcm_pro/config.ini",
            "config/sphaira/plugins/video.plugin",
            "config/sys-patch/config.ini",
            "hbmenu.nro",
            "hekate_ctcaer_6.5.6.bin",
            "switch/.overlays/run.sh",
            "switch/.overlays/sys-patch-overlay.ovl",
            "switch/Switch_90DNS_tester.nro",
            "switch/daybreak.nro",
            "switch/haze.nro",
            "switch/reboot_to_payload.nro",
            "switch/sphaira/sphaira.nro",
        ]
    );
    // Empty folders of the archives are kept.
    for folder in ["atmosphere/flags", "bootloader/ini"] {
        assert_eq!(tree[folder], (None, mode(0o755)), "{folder}");
    }
    assert_eq!(
        tree["atmosphere/contents/420000000000000B/flags/boot2.flag"]
            .0
            .as_deref(),
        Some(&b""[..])
    );
    let config = tree["config/sys-patch/config.ini"].0.clone().unwrap();
    assert!(config.starts_with(b"[options]\npatch_sysmmc=1"));
    assert!(config.ends_with(b"search all patterns\n"));
    assert_eq!(
        tree["switch/sphaira/sphaira.nro"].0.as_deref(),
        Some(&b"sphaira"[..])
    );
    // Modes: archive bits kept, 0644 otherwise.
    assert_eq!(tree["switch/.overlays/run.sh"].1, mode(0o755));
    assert_eq!(tree["hbmenu.nro"].1, mode(0o644));
    assert_eq!(tree["bootloader/hekate_ipl.ini"].1, mode(0o644));
    // emummc's post hook copied its hosts file.
    assert_eq!(
        tree["atmosphere/hosts/sysmmc.txt"],
        tree["atmosphere/hosts/emummc.txt"]
    );
    assert_eq!(mode_of(&fs::metadata(&out).unwrap()) & 0o777, mode(0o755));
    // Nothing is left beside the output.
    let beside: Vec<PathBuf> = fs::read_dir(work.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(beside, [out]);
}

#[test]
fn builds_the_same_tree_twice() {
    let cache = seeded_cache();
    let work = TempDir::new().unwrap();
    let (first, second) = (work.path().join("first"), work.path().join("second"));
    build(cache.path(), &first);
    build(cache.path(), &second);
    assert_eq!(snapshot(&first), snapshot(&second));
}

#[test]
fn without_target_each_target_gets_a_folder() {
    let cache = seeded_cache();
    let work = TempDir::new().unwrap();
    let out = work.path().join("out");
    succeeds(&parm(
        cache.path(),
        &["build", EXAMPLE, "-o", out.to_str().unwrap(), "--offline"],
    ));
    assert!(out.join("sd/hbmenu.nro").is_file());
}

#[test]
fn refuses_an_existing_output() {
    let cache = seeded_cache();
    let work = TempDir::new().unwrap();
    let output = parm(
        cache.path(),
        &[
            "build",
            EXAMPLE,
            "-o",
            work.path().to_str().unwrap(),
            "--offline",
        ],
    );
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("already exists"), "{stderr}");
}

#[test]
fn offline_names_what_is_missing() {
    let cache = TempDir::new().unwrap();
    let work = TempDir::new().unwrap();
    let out = work.path().join("sd");
    let output = parm(
        cache.path(),
        &["build", EXAMPLE, "-o", out.to_str().unwrap(), "--offline"],
    );
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("sd › atmosphere"), "{stderr}");
    assert!(stderr.contains("cannot fetch it offline"), "{stderr}");
    assert!(!out.exists());
}

#[test]
fn check_lists_placements_without_fetching() {
    let cache = TempDir::new().unwrap();
    let output = parm(cache.path(), &["check", EXAMPLE]);
    succeeds(&output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("sd › dns-tester: to /switch/Switch_90DNS_tester.nro"),
        "{stdout}"
    );
    assert!(fs::read_dir(cache.path()).unwrap().next().is_none());
}

#[test]
fn the_schema_command_prints_the_committed_schema() {
    let cache = TempDir::new().unwrap();
    let output = parm(cache.path(), &["schema"]);
    succeeds(&output);
    let committed = fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../schema/parmentier.schema.json"
    ))
    .unwrap();
    assert_eq!(output.stdout, committed);
}

#[test]
fn reads_the_recipe_from_stdin() {
    let cache = seeded_cache();
    let work = TempDir::new().unwrap();
    let out = work.path().join("sd");
    let mut child = Command::new(env!("CARGO_BIN_EXE_parm"))
        .args([
            "build",
            "-",
            "-o",
            out.to_str().unwrap(),
            "--offline",
            "--target",
            "sd",
        ])
        .env("PARMENTIER_CACHE", cache.path())
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&fs::read(EXAMPLE).unwrap())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    succeeds(&output);
    assert!(out.join("hbmenu.nro").is_file());
}

/// The example in a folder of its own, where its lock goes.
fn example_copy() -> (TempDir, PathBuf) {
    let folder = TempDir::new().unwrap();
    let recipe = folder.path().join("switch.yaml");
    fs::copy(EXAMPLE, &recipe).unwrap();
    (folder, recipe)
}

#[test]
fn a_locked_build_needs_its_github_sources_in_the_lock() {
    let cache = seeded_cache();
    let (folder, recipe) = example_copy();
    let out = folder.path().join("sd");
    let args = |extra: &'static str| {
        let mut args = vec![
            "build".to_owned(),
            recipe.to_str().unwrap().to_owned(),
            "-o".to_owned(),
            out.to_str().unwrap().to_owned(),
            "--target".to_owned(),
            "sd".to_owned(),
            "--offline".to_owned(),
        ];
        args.push(extra.to_owned());
        args
    };
    let run = |args: Vec<String>| {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        parm(cache.path(), &args)
    };
    let output = run(args("--locked"));
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("is not in the lock: run parm lock"),
        "{stderr}"
    );
    // Offline, the recipe's sha256s build it, and nothing is locked.
    succeeds(&run(args("--no-snippet")));
    assert!(!folder.path().join("parmentier.lock").exists());
    fs::write(folder.path().join("parmentier.lock"), "version = 7\n").unwrap();
    fs::remove_dir_all(&out).unwrap();
    let output = run(args("--no-snippet"));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("parmentier.lock: version 7 is not 1"),
        "{stderr}"
    );
}

#[test]
fn a_recipe_from_stdin_is_locked_only_by_name() {
    let cache = TempDir::new().unwrap();
    let output = parm(cache.path(), &["lock", "-"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("needs --lock-as NAME"), "{stderr}");
    let output = parm(cache.path(), &["build", "-", "-o", "out", "--locked"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--locked needs a lock"), "{stderr}");
}
