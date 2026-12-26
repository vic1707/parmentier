// SPDX-License-Identifier: 0BSD
use super::{
    keyed::One,
    package::{Main, Placement, Source},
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

fn packages(recipe: &Recipe) -> &Entries<Name, Package> {
    recipe.targets[0].value.packages.as_ref().unwrap()
}

#[test]
fn packages_keep_the_order_written() {
    let recipe =
        read("zeta: {inline: z, to: /z}\nalpha: {inline: a, to: /a}\nmid: {inline: m, to: /m}")
            .unwrap();
    let names: Vec<&str> = packages(&recipe).iter().map(|p| p.key.as_str()).collect();
    assert_eq!(names, ["zeta", "alpha", "mid"]);
}

#[test]
fn every_source_kind_reads() {
    let recipe = read(&format!(
        "a: {{path: x.zip, unpack: /}}
b: {{url: 'https://example.org/b.zip', sha256: {SHA}, extract: {{'**': /b/}}}}
c: {{inline_b64: aGk=, to: /c}}
d: {{inline_xz: aGk=, member: x, to: /d}}
e: {{github: {{repo: o/r, tag: v1, asset: 'r-*.zip'}}, folder: {{from: '*/x', to: /e/}}}}
f: {{github_file: {{repo: o/r, commit: 0123456789abcdef0123456789abcdef01234567, path: a/b, branch: main}}, to: /f}}
g: {{inline: x, to: /g}}
h:
  files:
    /h.ini:
      inline: |
        [a]
        b=1
      newline: crlf"
    ))
    .unwrap();
    let packages = packages(&recipe);
    assert!(matches!(
        &packages[0].value.main.0,
        Some(Main::Path {
            placement: One(Placement::Unpack { .. }),
            ..
        })
    ));
    assert!(matches!(
        &packages[3].value.main.0,
        Some(Main::InlineXz {
            placement: One(Placement::To {
                member: Some(_),
                ..
            }),
            ..
        })
    ));
    let files = packages[7].value.files.as_ref().unwrap();
    let One(Source::Inline {
        inline, newline, ..
    }) = &files[0].value
    else {
        panic!("h's file is inline text");
    };
    assert_eq!(inline, "[a]\nb=1\n");
    assert_eq!(*newline, source::Newline::Crlf);
}

#[test]
fn a_url_needs_its_sha256() {
    let error = message("a: {url: 'https://example.org/a', to: /a}");
    assert!(error.contains("missing field `sha256`"), "{error}");
    assert!(error.starts_with("sd › a (line 6):"), "{error}");
}

#[test]
fn flattened_errors_name_their_entry() {
    let error = message("a:\n  path: a\n  to: /a\n  files:\n    /b:\n      url: 'https://e.org/b'");
    assert!(error.starts_with("sd › a › /b (line 10):"), "{error}");
    let error = Recipe::parse(
        "parmentier: 1\ntargets:\n  sd:\n    profile: fat32\n    parts:\n      mk8:\n        packages:\n          c: {url: 'https://e.org/c', unpack: /}\n",
    )
    .expect_err("the recipe must be refused")
    .to_string();
    assert!(error.starts_with("sd › mk8 › c (line 8):"), "{error}");
    // A scalar's error keeps its own place.
    let error = message("a: {post: x, collisions: maybe}");
    assert!(error.starts_with("line 6:"), "{error}");
}

#[test]
fn a_drive_file_needs_its_sha256() {
    let error = message("a: {google_drive: 1IAOjlMG0AE7Gq8tiint5nRJvBG5FHPCP, to: /a}");
    assert!(error.contains("missing field `sha256`"), "{error}");
    let error = message(&format!(
        "a: {{google_drive: 'https://drive.google.com/file/d/1IAOjlMG0AE7Gq8tiint5nRJvBG5FHPCP', sha256: {SHA}, to: /a}}"
    ));
    assert!(error.contains("after /file/d/"), "{error}");
}

#[test]
fn placements_are_explicit_and_single() {
    let error = message("a: {path: a.zip}");
    assert!(
        error.contains("give a placement: one of to, unpack"),
        "{error}"
    );
    let error = message("a: {path: a.zip, to: /a, unpack: /}");
    assert!(
        error.contains("give only one placement: `to` or `unpack`"),
        "{error}"
    );
    let error = message("a: {to: /a, post: x}");
    assert!(error.contains("give a source: one of path, url"), "{error}");
}

#[test]
fn keys_that_belong_to_other_sources_are_refused() {
    let error = message("a: {path: a, newline: crlf, to: /a}");
    assert!(error.contains("unknown field `newline`"), "{error}");
    let error = message("a: {inline: x, member: y, to: /a}");
    assert!(error.contains("unknown field `member`"), "{error}");
    let error = message("a: {inline: x, unpack: /}");
    assert!(error.contains("unknown field `unpack`"), "{error}");
    let error = message(&format!("a: {{inline: x, sha256: {SHA}, to: /a}}"));
    assert!(error.contains("unknown field `sha256`"), "{error}");
    let error = message("a: {path: a.zip, member: x, unpack: /}");
    assert!(error.contains("unknown field `member`"), "{error}");
    let error = message("a: {path: a, inline: aGk=, to: /a}");
    assert!(
        error.contains("give only one source: `path` or `inline`"),
        "{error}"
    );
    let error = message("a: {files: {/a: {path: a, to: /b}}}");
    assert!(error.contains("unknown field `to`"), "{error}");
}

#[test]
fn unknown_keys_are_named_first() {
    let error = message("a:\n  path: a.zip\n  unpakc: /");
    assert!(error.contains("unknown key `unpakc`"), "{error}");
    // Flattened keys are read from a copy, so the error names the package,
    // at its key.
    assert!(error.starts_with("sd › a (line 6):"), "{error}");
    let error = message("a: {post: x, unpakc: /}");
    assert!(error.contains("unknown key `unpakc`"), "{error}");
    let error = Recipe::parse(
        "parmentier: 1\ntargets:\n  sd:\n    profile: fat32\n    colisions: error\n    packages: {a: {post: x}}",
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains(
            "line 5: unknown key `colisions`: a target takes profile, collisions, packages"
        ),
        "{error}"
    );
}

#[test]
fn binary_scalars_are_read_as_their_base64() {
    // `/w==` is the byte 0xFF, which no text holds.
    let recipe = Recipe::parse(
        "parmentier: 1
x-firmware: !!binary /w==
targets:
  sd:
    profile: posix
    packages:
      a: {inline_xz: !!binary /Td6WFoAAATm1rRGAgAhARYA, to: /a}",
    );
    let recipe = recipe.unwrap();
    let Some(Main::InlineXz { inline_xz, .. }) = &packages(&recipe)[0].value.main.0 else {
        panic!("a is inline_xz");
    };
    // xz's magic, its stream flags and their CRC, then a block header's start.
    assert_eq!(
        inline_xz.as_slice(),
        b"\xfd7zXZ\0\0\x04\xe6\xd6\xb4\x46\x02\0\x21\x01\x16\0"
    );
}

#[test]
fn ignore_takes_globs_from_the_card_s_root_on_targets_only() {
    let parse = |target: &str| {
        Recipe::parse(&format!(
            "parmentier: 1\ntargets:\n  sd:\n    profile: fat32\n{target}    packages: {{a: {{inline: a, to: /a}}}}\n"
        ))
    };
    let recipe = parse("    ignore: [/Nintendo, /**/._*]\n").unwrap();
    let ignore: Vec<&str> = recipe.targets[0]
        .value
        .ignore
        .iter()
        .map(|glob| glob.as_str())
        .collect();
    assert_eq!(ignore, ["/Nintendo", "/**/._*"]);
    let error = parse("    ignore: [Nintendo]\n").unwrap_err().to_string();
    assert!(error.contains("starts at the card's root"), "{error}");
    let error = parse("    parts: {p: {ignore: [/x], packages: {b: {inline: b, to: /b}}}}\n")
        .unwrap_err()
        .to_string();
    assert!(error.contains("unknown key `ignore`"), "{error}");
}

#[test]
fn x_keys_are_the_recipes_targets_and_packages_own() {
    let recipe = Recipe::parse(
        "parmentier: 1
x-firmware: &fw {version: 19.0.1}
targets:
  sd:
    profile: posix
    x-note: hi
    packages:
      a: {inline: x, to: /a, x-version: 1.1.1, x-firmware: *fw}",
    );
    assert!(recipe.is_ok(), "{recipe:?}");
    let error = Recipe::parse(
        "parmentier: 1\nfirmware: 19\ntargets: {sd: {profile: posix, packages: {a: {post: x}}}}",
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("unknown key `firmware`: your own keys start with x-"),
        "{error}"
    );
    let error = message("a: {inline: x, to: /a, version: 1}");
    assert!(
        error.ends_with("unknown key `version`: your own keys start with x-"),
        "{error}"
    );
    let error = Recipe::parse(
        "parmentier: 1
targets: {sd: {profile: posix, note: hi, packages: {a: {post: x}}}}",
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("line 2: unknown key `note`"), "{error}");
    assert!(error.ends_with("your own keys start with x-"), "{error}");
    let error = message("a: {files: {/a: {inline: x, x-note: hi}}}");
    assert!(error.contains("unknown field `x-note`"), "{error}");
}

#[test]
fn bad_values_name_their_line() {
    let error = message("a:\n  post: x\n  files:\n    /a: {inline: x}\n    /b/: {inline: y}");
    assert!(error.contains("is a folder"), "{error}");
    let error = message("a:\n  post: x\n  files:\n    /a: {path: a}\n    /b: {path: b, to: /c}");
    assert!(error.contains("line 10"), "{error}");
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
    assert!(
        error.contains("this parmentier reads recipe format 1"),
        "{error}"
    );
}

#[test]
fn limits_read_units() {
    let recipe = Recipe::parse(&recipe_with("a: {inline: a, to: /a}").replace(
        "targets:",
        "limits: {archive_member: 1 GiB, archive_total: 2048}\ntargets:",
    ))
    .unwrap();
    assert_eq!(*recipe.limits.archive_member, 1 << 30);
    assert_eq!(*recipe.limits.archive_total, 2048);
    assert_eq!(recipe.limits.hook_memory, Limits::default().hook_memory);
}

#[test]
fn hooks_read_as_text_or_path() {
    let recipe = read("a: {post: 'log.info(1)'}\nb: {check: {path: hooks/b.luau}}").unwrap();
    let packages = packages(&recipe);
    assert!(
        matches!(&packages[0].value.post, Some(hook::Hook::Text(script)) if script.as_str() == "log.info(1)")
    );
    assert!(
        matches!(&packages[1].value.check, Some(hook::Hook::File(file)) if file.path.as_os_str() == "hooks/b.luau")
    );
    let error = message("a: {post: {url: x}}");
    assert!(
        error.contains("a hook: Luau text, or {path: FILE}"),
        "{error}"
    );
}

#[test]
fn hosts_give_targets_they_read_themselves() {
    let target = |text: &str| Entry {
        key: Name::try_from("sd".to_owned()).unwrap(),
        pos: Pos { line: 3, column: 1 },
        value: crate::yaml::parse::<Target>(text).unwrap(),
    };
    let recipe = Recipe::<()>::from_targets(
        vec![target(
            "profile: fat32\npackages:\n  a: {inline: x, to: /a.txt}\n",
        )],
        Limits::default(),
    )
    .unwrap();
    assert_eq!(recipe.targets.len(), 1);
    let posix = "profile: posix\npackages:\n  a: {inline: x, to: /a.txt}\n";
    let erased: Target = target(posix).value.erased();
    assert_eq!(erased.profile, Profile::Posix);
    let error = Recipe::<()>::from_targets(Vec::new(), Limits::default()).unwrap_err();
    assert_eq!(error.to_string(), "give at least one entry");
    let error = Recipe::<()>::from_targets(
        vec![target("profile: fat32\npackages:\n  a: {}\n")],
        Limits::default(),
    )
    .unwrap_err();
    assert!(error.to_string().starts_with("sd › a (line 3)"), "{error}");
}
