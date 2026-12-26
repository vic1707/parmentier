// SPDX-License-Identifier: 0BSD
//! How `parm` shows an error in the recipe.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::process::Command;

use tempfile::TempDir;

/// `parm check` on `recipe`, with `args` after it: its stderr.
fn check(recipe: &str, args: &[&str]) -> String {
    let work = TempDir::new().unwrap();
    let path = work.path().join("r.yaml");
    std::fs::write(&path, recipe).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_parm"))
        .arg("check")
        .arg(&path)
        .args(args)
        .env_remove("PARMENTIER_CACHE")
        .output()
        .unwrap();
    assert!(!output.status.success());
    String::from_utf8(output.stderr).unwrap()
}

const FOLDER_AS_FILE: &str = "parmentier: 1
targets:
  sd:
    profile: posix
    packages:
      p: {inline: secret, to: /a/}
";

#[test]
fn errors_show_the_line_they_name() {
    let error = check(FOLDER_AS_FILE, &[]);
    assert!(error.starts_with("error: \"/a/\" is a folder"), "{error}");
    assert!(error.contains("r.yaml:6:7"), "{error}");
    assert!(
        error.contains("6 |       p: {inline: secret, to: /a/}"),
        "{error}"
    );
    assert!(error.contains("^ sd › p"), "{error}");
}

#[test]
fn errors_after_parsing_name_the_package() {
    let error = check(
        "parmentier: 1
targets:
  sd:
    profile: fat32
    packages:
      p: {inline: hi, to: \"/a:b\"}
",
        &[],
    );
    assert!(error.contains("6 |       p: {inline: hi"), "{error}");
    assert!(error.contains("sd › p"), "{error}");
}

#[test]
fn no_snippet_names_the_package_and_line_only() {
    let error = check(FOLDER_AS_FILE, &["--no-snippet"]);
    assert!(
        error.contains("r.yaml: sd › p (line 6): \"/a/\" is a folder"),
        "{error}"
    );
    assert!(!error.contains("secret"), "{error}");
}

#[test]
fn parm_knows_no_generator_key() {
    let error = check(
        "parmentier: 1\ntargets:\n  usb:\n    profile: fat32\n    apps: {}\n",
        &[],
    );
    assert!(
        error.starts_with(
            "error: unknown key `apps`: a target takes profile, collisions, packages, parts, ignore; your own keys start with x-\n"
        ),
        "{error}"
    );
}
