// SPDX-License-Identifier: 0BSD
use super::{
    package::{ArchiveOp, File, MainKind},
    source::FileSource,
    *,
};

const SHA: &str = "08f1a17a588caabd06cddb7d6342284589ddba253e23745ab03a27c3e2ec4685";

/// `packages` as the packages of a target `sd`.
fn recipe_with(packages: &str) -> String {
    let indented: String = packages
        .lines()
        .map(|line| format!("      {line}\n"))
        .collect();
    format!("parmentier: 1\ntargets:\n  sd:\n    profile: fat32\n    packages:\n{indented}")
}

fn read(packages: &str) -> Result<Recipe> {
    Recipe::parse(&recipe_with(packages))
}

fn message(packages: &str) -> String {
    read(packages)
        .expect_err("the recipe must be refused")
        .to_string()
}

#[test]
fn packages_keep_the_order_written() {
    let recipe = read(
        "zeta: {inline: aGk=, to: /z}\nalpha: {inline: aGk=, to: /a}\nmid: {inline: aGk=, to: /m}",
    )
    .unwrap();
    let names: Vec<&str> = recipe.targets[0]
        .packages
        .iter()
        .map(|package| package.name.as_str())
        .collect();
    assert_eq!(names, ["zeta", "alpha", "mid"]);
}

#[test]
fn every_source_kind_reads() {
    let recipe = read(&format!(
        "a: {{path: x.zip, unpack: /}}
b: {{url: 'https://example.org/b.zip', sha256: {SHA}, extract: {{'**': /b/}}}}
c: {{inline: aGk=, to: /c}}
d: {{inline_xz: aGk=, member: x, to: /d}}
e: {{github: {{repo: o/r, tag: v1, asset: 'r-*.zip'}}, folder: {{from: '*/x', to: /e/}}}}
f: {{github_file: {{repo: o/r, commit: 0123456789abcdef0123456789abcdef01234567, path: a/b, branch: main}}, to: /f}}
g:
  files:
    /g.ini:
      text: |
        [a]
        b=1
      newline: crlf"
    ))
    .unwrap();
    let packages = &recipe.targets[0].packages;
    assert!(matches!(
        packages[0].main.as_ref().unwrap().kind,
        MainKind::Archive {
            source: FileSource::Path { .. },
            op: ArchiveOp::Unpack(_),
            ..
        }
    ));
    assert!(matches!(
        packages[3].main.as_ref().unwrap().kind,
        MainKind::File {
            file: File::Source {
                member: Some(_),
                ..
            },
            ..
        }
    ));
    let File::Text { text, newline, .. } = &packages[6].files[0].file else {
        panic!("g's file is text");
    };
    assert_eq!(text, "[a]\nb=1\n");
    assert_eq!(*newline, source::Newline::Crlf);
}

#[test]
fn a_url_needs_its_sha256() {
    let error = message("a: {url: 'https://example.org/a', to: /a}");
    assert!(error.contains("a url needs its sha256"), "{error}");
    assert!(error.starts_with("sd › a (line 6)"), "{error}");
}

#[test]
fn placements_are_explicit_and_single() {
    let error = message("a: {path: a.zip}");
    assert!(
        error.contains("give the main source's placement"),
        "{error}"
    );
    let error = message("a: {path: a.zip, to: /a, unpack: /}");
    assert!(error.contains("give only one placement"), "{error}");
    let error = message("a: {to: /a, post: x}");
    assert!(error.contains("none is given"), "{error}");
}

#[test]
fn keys_that_belong_to_other_sources_are_refused() {
    let error = message("a: {path: a, newline: crlf, to: /a}");
    assert!(
        error.contains("`newline` only applies to a `text` source"),
        "{error}"
    );
    let error = message("a: {text: x, member: y, to: /a}");
    assert!(error.contains("takes no `member`"), "{error}");
    let error = message("a: {text: x, unpack: /}");
    assert!(error.contains("use `to`"), "{error}");
    let error = message("a: {path: a.zip, member: x, unpack: /}");
    assert!(error.contains("place it with `to`"), "{error}");
    let error = message("a: {path: a, inline: aGk=, to: /a}");
    assert!(error.contains("give only one source"), "{error}");
    let error = message("a: {sha256: x, to: /a}");
    assert!(error.contains("SHA-256"), "{error}");
}

#[test]
fn unknown_keys_and_bad_values_name_their_line() {
    let error = message("a:\n  path: a.zip\n  unpakc: /");
    assert!(error.contains("unpakc"), "{error}");
    assert!(error.contains("line 8"), "{error}");
    let error = message("a:\n  path: a.zip\n  to: /");
    assert!(error.contains("is a folder"), "{error}");
}

#[test]
fn the_root_is_not_a_file() {
    let error = message("a: {path: a, to: /}");
    assert!(error.contains("is a folder"), "{error}");
}

#[test]
fn names_are_listed_once() {
    let error = message("a: {path: a, to: /a}\na: {path: b, to: /b}");
    assert!(error.contains("listed twice"), "{error}");
}

#[test]
fn a_package_must_do_something() {
    let error = message("a: {collisions: error}");
    assert!(error.contains("does nothing"), "{error}");
}

#[test]
fn only_format_one_exists() {
    let error = Recipe::parse("parmentier: 2\ntargets: {}")
        .unwrap_err()
        .to_string();
    assert!(error.contains("format 2 is unknown"), "{error}");
}

#[test]
fn limits_read_units() {
    let recipe = Recipe::parse(&recipe_with("a: {inline: aGk=, to: /a}").replace(
        "targets:",
        "limits: {archive_member: 1 GiB, archive_total: 2048}\ntargets:",
    ))
    .unwrap();
    assert_eq!(recipe.limits.archive_member, ByteSize(1 << 30));
    assert_eq!(recipe.limits.archive_total, ByteSize(2048));
    assert_eq!(recipe.limits.hook_memory, Limits::default().hook_memory);
}

#[test]
fn hooks_read_as_text_or_path() {
    let recipe = read("a: {post: 'log.info(1)'}\nb: {check: {path: hooks/b.luau}}").unwrap();
    let packages = &recipe.targets[0].packages;
    assert_eq!(
        packages[0].post,
        Some(hook::Hook::Text("log.info(1)".into()))
    );
    assert_eq!(
        packages[1].check,
        Some(hook::Hook::Path("hooks/b.luau".into()))
    );
    let error = message("a: {post: {url: x}}");
    assert!(error.contains("url"), "{error}");
}
