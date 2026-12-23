// SPDX-License-Identifier: 0BSD
//! Parts of a target: named groups of packages that go in its tree.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use support::{Workspace, files};

/// A target `t` with its own package `a`, then `parts`, written at the
/// target's indentation.
fn recipe(collisions: &str, parts: &str) -> String {
    format!(
        "parmentier: 1
targets:
  t:
    profile: fat32
    collisions: {collisions}
    packages:
      a: {{inline: a, to: /a.txt}}
    parts:
{parts}"
    )
}

#[test]
fn parts_go_in_their_target_s_tree() {
    let work = Workspace::new();
    let report = work
        .build_text(&recipe(
            "error",
            "      mk8:
        packages:
          ctgp: {inline: ctgp, to: /mk8/ctgp.txt, post: \"log.info(tree:owner('/a.txt'))\"}
      smo:
        x-note: a part takes x- keys
        packages:
          rando: {inline: rando, to: /smo/rando.txt}
",
        ))
        .unwrap();
    let found = files(&work.out());
    let names: Vec<&str> = found.keys().map(String::as_str).collect();
    assert_eq!(names, ["t/a.txt", "t/mk8/ctgp.txt", "t/smo/rando.txt"]);
    let notices = work.notices.0.lock().unwrap().clone();
    assert!(
        notices.contains(&"info: t › mk8 › ctgp: a".to_owned()),
        "a hook is named by its part, and tree:owner gives a package: {notices:?}"
    );
    assert!(!report.identity.hex().is_empty());
}

#[test]
fn two_parts_never_place_one_path() {
    let work = Workspace::new();
    // `overwrite` settles clashes inside a part, never between two.
    let error = work
        .build_text(&recipe(
            "overwrite",
            "      mk8:
        packages:
          ctgp: {inline: mk8, to: /config.ini}
          again: {inline: mk8 again, to: /config.ini}
      smo:
        packages:
          rando: {inline: smo, to: /CONFIG.INI}
",
        ))
        .expect_err("two parts place /config.ini");
    let message = error.to_string();
    assert!(
        message.contains("t › smo › rando")
            && message.contains("mk8 › again and smo › rando both place /CONFIG.INI")
            && message.contains("Two parts never place one path"),
        "{message}"
    );
    assert!(!work.out().exists());

    let work = Workspace::new();
    let error = work
        .build_text(&recipe(
            "overwrite",
            "      mk8:\n        packages:\n          ctgp: {inline: b, to: /a.txt}\n",
        ))
        .expect_err("a part and the target place /a.txt");
    assert!(
        error
            .to_string()
            .contains("a and mk8 › ctgp both place /a.txt"),
        "{error}"
    );

    let work = Workspace::new();
    work.build_text(&recipe(
        "overwrite",
        "      mk8:\n        packages:\n          same: {inline: a, to: /a.txt}\n",
    ))
    .expect("the same file twice is fine");
}

#[test]
fn package_names_differ_across_parts() {
    let work = Workspace::new();
    let error = work
        .build_text(&recipe(
            "error",
            "      mk8:\n        packages:\n          a: {inline: b, to: /b.txt}\n",
        ))
        .expect_err("two packages are named a");
    assert!(
        error.to_string().contains("two packages are named a"),
        "{error}"
    );
}

#[test]
fn a_part_is_not_a_target() {
    let work = Workspace::new();
    for (part, refusal) in [
        (
            "profile: fat32\n        packages: {b: {inline: b, to: /b}}",
            "unknown key `profile`: a part takes packages",
        ),
        (
            "parts: {c: {packages: {c: {inline: c, to: /c}}}}",
            "unknown key `parts`",
        ),
        ("x-note: empty", "the part places nothing: give `packages`"),
        ("packages: {b: {}}", "t › mk8 › b"),
    ] {
        let error = work
            .build_text(&recipe("error", &format!("      mk8:\n        {part}\n")))
            .expect_err(part)
            .to_string();
        assert!(error.contains(refusal), "{part}: {error}");
    }
}
