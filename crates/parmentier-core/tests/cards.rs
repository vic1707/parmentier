// SPDX-License-Identifier: 0BSD
//! Comparing a recipe's tree with a card, and syncing the card.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::{fs, path::Path};

use parmentier_core::{
    Network, Options, Quiet, Recipe,
    card::{self, Comparison, Conflict, Look, Side, State, Take},
    recipe::path::TreePath,
};
use support::Workspace;

/// A recipe of one target `sd` holding `packages`, on posix.
fn recipe(packages: &str) -> Recipe {
    let indented: String = packages
        .lines()
        .map(|line| format!("      {line}\n"))
        .collect();
    Recipe::parse(&format!(
        "parmentier: 1\ntargets:\n  sd:\n    profile: posix\n    packages:\n{indented}"
    ))
    .unwrap()
}

fn compare_with(work: &Workspace, card: &Path, packages: &str, look: Look) -> Comparison {
    let options = Options {
        base: work.dir.path(),
        target: None,
        cache: &work.cache,
        network: Network::Offline,
        observer: &Quiet,
        lock: None,
    };
    card::compare(&recipe(packages), card, &options, look).unwrap()
}

fn compare(work: &Workspace, card: &Path, packages: &str) -> Comparison {
    compare_with(work, card, packages, Look::default())
}

/// Each file's path and state.
fn states(comparison: &Comparison) -> Vec<(String, State)> {
    comparison
        .files()
        .iter()
        .map(|file| (file.path.to_string(), file.state))
        .collect()
}

fn card(work: &Workspace) -> std::path::PathBuf {
    let card = work.dir.path().join("card");
    fs::create_dir_all(&card).unwrap();
    card
}

fn read(card: &Path, path: &str) -> String {
    fs::read_to_string(card.join(path)).unwrap()
}

#[test]
fn a_new_card_gets_everything_and_then_is_the_same() {
    let work = Workspace::new();
    let card = card(&work);
    let packages = "a: {inline: a, to: /a/a.txt, x-version: 1.0}\nb: {inline: b, to: /b.txt}";
    let comparison = compare(&work, &card, packages);
    assert!(!comparison.synced_before());
    assert_eq!(
        states(&comparison),
        [
            ("/a/a.txt".to_owned(), State::Added),
            ("/b.txt".to_owned(), State::Added)
        ]
    );
    let totals = comparison.sync(&Quiet, false).unwrap();
    assert_eq!(totals.added, 2);
    assert_eq!(read(&card, "a/a.txt"), "a");
    let manifest = read(&card, ".parmentier/manifest.json");
    assert!(manifest.contains("\"target\": \"sd\""), "{manifest}");

    let again = compare(&work, &card, packages);
    assert!(again.synced_before());
    assert!(again.files().iter().all(|file| file.state == State::Same));
    let name = again.owners()[0].package.clone();
    assert_eq!(again.versions(&name), (Some("1.0"), Some("1.0")));
}

#[test]
fn a_card_never_synced_adopts_what_matches_only() {
    let work = Workspace::new();
    let card = card(&work);
    fs::write(card.join("same.txt"), "same").unwrap();
    fs::write(card.join("other.txt"), "mine").unwrap();
    fs::write(card.join("unowned.txt"), "left alone").unwrap();
    let packages = "a: {inline: same, to: /same.txt}\nb: {inline: recipe, to: /other.txt}";
    let comparison = compare(&work, &card, packages);
    assert_eq!(
        states(&comparison),
        [
            ("/other.txt".to_owned(), State::Conflict(Conflict::NotOwned)),
            ("/same.txt".to_owned(), State::Adopted)
        ]
    );
    // Not settled, the conflict is left as on the card, and the rest synced.
    let totals = comparison.sync(&Quiet, false).unwrap();
    assert_eq!((totals.conflicts, totals.adopted), (1, 1));
    assert_eq!(read(&card, "other.txt"), "mine");

    // Kept for the card, it is not reported again.
    let again = compare(&work, &card, packages);
    assert!(again.files().iter().all(|file| file.state == State::Same));
    assert_eq!(read(&card, "unowned.txt"), "left alone");

    // Until the recipe changes it.
    let changed = "a: {inline: same, to: /same.txt}\nb: {inline: newer, to: /other.txt}";
    let mut comparison = compare(&work, &card, changed);
    assert_eq!(
        states(&comparison)[0],
        (
            "/other.txt".to_owned(),
            State::Conflict(Conflict::BothChanged)
        )
    );
    let path = TreePath::parse("/other.txt").unwrap();
    comparison.settle(&Take::Path(Side::Recipe, path)).unwrap();
    comparison.sync(&Quiet, false).unwrap();
    assert_eq!(read(&card, "other.txt"), "newer");
}

#[test]
fn the_recipe_s_changes_and_the_card_s_are_told_apart() {
    let work = Workspace::new();
    let card = card(&work);
    let before = "\
a: {inline: a1, to: /a.txt}
b: {inline: b1, to: /b.txt}
c: {inline: c1, to: /c.txt}
d: {inline: d1, to: /d/d.txt}
e: {inline: e1, to: /e.txt}
f: {inline: f1, to: /f.txt}";
    compare(&work, &card, before).sync(&Quiet, false).unwrap();
    fs::write(card.join("b.txt"), "b on the card").unwrap();
    fs::write(card.join("c.txt"), "c on the card").unwrap();
    fs::remove_file(card.join("e.txt")).unwrap();
    fs::write(card.join("f.txt"), "f on the card").unwrap();
    let after = "\
a: {inline: a2, to: /a.txt}
b: {inline: b1, to: /b.txt}
c: {inline: c2, to: /c.txt}
e: {inline: e1, to: /e.txt}";
    let comparison = compare(&work, &card, after);
    assert_eq!(
        states(&comparison),
        [
            ("/a.txt".to_owned(), State::Replaced),
            ("/b.txt".to_owned(), State::KeptChanged),
            ("/c.txt".to_owned(), State::Conflict(Conflict::BothChanged)),
            ("/d/d.txt".to_owned(), State::Removed),
            ("/e.txt".to_owned(), State::KeptRemoved),
            (
                "/f.txt".to_owned(),
                State::Conflict(Conflict::DroppedChanged)
            ),
        ]
    );
    let mut comparison = comparison;
    comparison.settle(&Take::All(Side::Recipe)).unwrap();
    let totals = comparison.sync(&Quiet, false).unwrap();
    assert_eq!((totals.replaced, totals.removed, totals.kept), (2, 2, 2));
    assert_eq!(read(&card, "a.txt"), "a2");
    assert_eq!(read(&card, "b.txt"), "b on the card");
    assert_eq!(read(&card, "c.txt"), "c2");
    assert!(!card.join("d").exists(), "an emptied folder goes");
    assert!(!card.join("e.txt").exists());
    assert!(!card.join("f.txt").exists());
    let again = compare(&work, &card, after);
    assert!(again.files().iter().all(|file| file.state == State::Same));
}

#[test]
fn size_and_time_skip_reading_a_file_unless_verified() {
    let work = Workspace::new();
    let card = card(&work);
    let packages = "a: {inline: aaaa, to: /a.txt}";
    compare(&work, &card, packages).sync(&Quiet, false).unwrap();
    let path = card.join("a.txt");
    let time = fs::metadata(&path).unwrap().modified().unwrap();
    fs::write(&path, "bbbb").unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(time)
        .unwrap();
    assert_eq!(
        states(&compare(&work, &card, packages)),
        [("/a.txt".to_owned(), State::Same)]
    );
    assert_eq!(
        states(&compare_with(
            &work,
            &card,
            packages,
            Look {
                verify: true,
                ..Look::default()
            }
        )),
        [("/a.txt".to_owned(), State::KeptChanged)]
    );
}

#[test]
fn the_card_s_folders_and_manifest_are_guarded() {
    let work = Workspace::new();
    let card = card(&work);
    let options = Options {
        base: work.dir.path(),
        target: None,
        cache: &work.cache,
        network: Network::Offline,
        observer: &Quiet,
        lock: None,
    };
    let error = card::compare(
        &recipe("a: {inline: a, to: /.parmentier/x}"),
        &card,
        &options,
        Look::default(),
    )
    .err()
    .unwrap()
    .to_string();
    assert!(error.contains("keeps the card's manifest"), "{error}");

    fs::write(card.join("d"), "a file").unwrap();
    let error = card::compare(
        &recipe("a: {inline: a, to: /d/a}"),
        &card,
        &options,
        Look::default(),
    )
    .err()
    .unwrap()
    .to_string();
    assert!(error.contains("/d is a file on the card"), "{error}");

    let other = Options {
        target: Some("usb"),
        ..options
    };
    compare(&work, &card, "a: {inline: a, to: /a}")
        .sync(&Quiet, false)
        .unwrap();
    let error = card::compare(
        &recipe("a: {inline: a, to: /a}"),
        &card,
        &other,
        Look::default(),
    )
    .err()
    .unwrap()
    .to_string();
    assert!(error.contains("holds the target sd, not usb"), "{error}");
}

#[test]
fn a_pruning_sync_removes_what_neither_the_recipe_nor_ignore_knows() {
    let work = Workspace::new();
    let card = card(&work);
    let recipe = Recipe::parse(
        "parmentier: 1
targets:
  sd:
    profile: fat32
    ignore: [/nintendo, /**/._*]
    packages:
      a: {inline: a, to: /a.txt}
      keep: {inline: k, to: /keep/a.txt}",
    )
    .unwrap();
    let options = Options {
        base: work.dir.path(),
        target: None,
        cache: &work.cache,
        network: Network::Offline,
        observer: &Quiet,
        lock: None,
    };
    let look = Look {
        untracked: true,
        ..Look::default()
    };
    for (path, text) in [
        ("junk/x.txt", "x"),
        ("junk/sub/y.txt", "y"),
        ("keep/extra.txt", "e"),
        ("Nintendo/save.dat", "s"),
        ("._a.txt", "macOS"),
        ("._other.txt", "macOS"),
    ] {
        fs::create_dir_all(card.join(path).parent().unwrap()).unwrap();
        fs::write(card.join(path), text).unwrap();
    }
    fs::create_dir(card.join("empty")).unwrap();

    let comparison = card::compare(&recipe, &card, &options, look).unwrap();
    let untracked: Vec<&str> = comparison
        .untracked()
        .iter()
        .map(|entry| entry.path.as_str())
        .collect();
    assert_eq!(
        untracked,
        [
            "/empty/",
            "/junk/sub/y.txt",
            "/junk/x.txt",
            "/keep/extra.txt"
        ]
    );
    assert_eq!(comparison.totals().untracked, 4);
    // Not looked for: nothing to prune.
    let error = card::compare(&recipe, &card, &options, Look::default())
        .unwrap()
        .sync(&Quiet, true)
        .unwrap_err()
        .to_string();
    assert!(error.contains("looked for untracked files"), "{error}");

    comparison.sync(&Quiet, true).unwrap();
    for gone in ["junk", "empty", "keep/extra.txt"] {
        assert!(!card.join(gone).exists(), "{gone}");
    }
    for kept in [
        "a.txt",
        "keep/a.txt",
        "Nintendo/save.dat",
        "._other.txt",
        ".parmentier/manifest.json",
    ] {
        assert!(card.join(kept).exists(), "{kept}");
    }
    // Beside a file the sync wrote, macOS's attributes go with the old file.
    assert_eq!(
        card.join("._a.txt").exists(),
        !cfg!(target_os = "macos"),
        "._a.txt"
    );
    let again = card::compare(&recipe, &card, &options, look).unwrap();
    assert!(again.untracked().is_empty());
}

#[cfg(unix)]
#[test]
fn an_unreadable_folder_is_named_unless_ignored() {
    use std::os::unix::fs::PermissionsExt as _;
    let work = Workspace::new();
    let card = card(&work);
    fs::create_dir(card.join("locked")).unwrap();
    fs::set_permissions(card.join("locked"), fs::Permissions::from_mode(0o000)).unwrap();
    let options = Options {
        base: work.dir.path(),
        target: None,
        cache: &work.cache,
        network: Network::Offline,
        observer: &Quiet,
        lock: None,
    };
    let look = Look {
        untracked: true,
        ..Look::default()
    };
    let read = |ignore: &str| {
        let recipe = Recipe::parse(&format!(
            "parmentier: 1\ntargets:\n  sd:\n    profile: posix\n    ignore: [{ignore}]\n    packages:\n      a: {{inline: a, to: /a.txt}}"
        ))
        .unwrap();
        card::compare(&recipe, &card, &options, look).map(|comparison| comparison.untracked().len())
    };
    let error = read("/other").err().unwrap().to_string();
    fs::set_permissions(card.join("locked"), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        error.contains("cannot read /locked on the card")
            && error.contains("add it to the target's ignore"),
        "{error}"
    );
    fs::set_permissions(card.join("locked"), fs::Permissions::from_mode(0o000)).unwrap();
    let untracked = read("/locked").unwrap();
    fs::set_permissions(card.join("locked"), fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(untracked, 0);
}

#[test]
fn force_takes_back_what_the_card_changed_or_removed() {
    let work = Workspace::new();
    let card = card(&work);
    let packages =
        "a: {inline: a, to: /a.txt}\nb: {inline: b, to: /b.txt}\nc: {inline: c, to: /c.txt}";
    compare(&work, &card, packages).sync(&Quiet, false).unwrap();
    fs::write(card.join("a.txt"), "mine").unwrap();
    fs::remove_file(card.join("b.txt")).unwrap();
    // Kept for the card: not reported again.
    let totals = compare(&work, &card, packages).sync(&Quiet, false).unwrap();
    assert_eq!(totals.kept, 2);
    assert!(
        compare(&work, &card, packages)
            .files()
            .iter()
            .all(|file| file.change().is_none())
    );

    let mut comparison = compare(&work, &card, packages);
    comparison.force();
    let totals = comparison.totals();
    assert_eq!((totals.replaced, totals.added), (1, 1));
    comparison.sync(&Quiet, false).unwrap();
    assert_eq!(read(&card, "a.txt"), "a");
    assert_eq!(read(&card, "b.txt"), "b");
    let again = compare(&work, &card, packages);
    assert!(again.files().iter().all(|file| file.state == State::Same));
}

#[test]
fn text_changed_on_both_sides_on_lines_apart_is_merged() {
    let work = Workspace::new();
    let card = card(&work);
    let v1 = r#"a: {inline: "one\ntwo\nthree\n", to: /a.ini}"#;
    compare(&work, &card, v1).sync(&Quiet, false).unwrap();
    assert!(card.join(".parmentier/texts.json.xz").is_file());
    fs::write(card.join("a.ini"), "ONE\ntwo\nthree\n").unwrap();

    // The recipe changes another line: both changes are kept.
    let v2 = r#"a: {inline: "one\ntwo\nTHREE\n", to: /a.ini}"#;
    let comparison = compare(&work, &card, v2);
    assert_eq!(states(&comparison), [("/a.ini".to_owned(), State::Merged)]);
    assert_eq!(
        comparison.files()[0].merged(),
        Some(&b"ONE\ntwo\nTHREE\n"[..])
    );
    let totals = comparison.sync(&Quiet, false).unwrap();
    assert_eq!(totals.merged, 1);
    assert_eq!(read(&card, "a.ini"), "ONE\ntwo\nTHREE\n");

    // The merge is the card's version from now on, and the recipe's v2 the
    // ancestor of the next merge.
    assert_eq!(states(&compare(&work, &card, v2))[0].1, State::Same);
    let v3 = r#"a: {inline: "one\ntwo\nfour\n", to: /a.ini}"#;
    let comparison = compare(&work, &card, v3);
    assert_eq!(states(&comparison)[0].1, State::Merged);
    comparison.sync(&Quiet, false).unwrap();
    assert_eq!(read(&card, "a.ini"), "ONE\ntwo\nfour\n");

    // Changes on adjacent lines are one change, as in git: a conflict.
    let v4 = r#"a: {inline: "one\nTWO\nfour\n", to: /a.ini}"#;
    assert_eq!(
        states(&compare(&work, &card, v4))[0].1,
        State::Conflict(Conflict::BothChanged)
    );
}

#[test]
fn a_merge_is_refused_on_the_same_lines_and_can_be_settled() {
    let work = Workspace::new();
    let card = card(&work);
    let v1 = r#"a: {inline: "one\ntwo\n", to: /a.ini}
b: {inline: "x\ny\nz\n", to: /b.ini}"#;
    compare(&work, &card, v1).sync(&Quiet, false).unwrap();
    fs::write(card.join("a.ini"), "one\nmine\n").unwrap();
    fs::write(card.join("b.ini"), "X\ny\nz\n").unwrap();

    let v2 = r#"a: {inline: "one\ntheirs\n", to: /a.ini}
b: {inline: "x\ny\nZ\n", to: /b.ini}"#;
    let mut comparison = compare(&work, &card, v2);
    assert_eq!(
        states(&comparison),
        [
            ("/a.ini".to_owned(), State::Conflict(Conflict::BothChanged)),
            ("/b.ini".to_owned(), State::Merged)
        ]
    );
    // A merge can be refused, for the card.
    let path = TreePath::parse("/b.ini").unwrap();
    comparison.settle(&Take::Path(Side::Card, path)).unwrap();
    let totals = comparison.sync(&Quiet, false).unwrap();
    assert_eq!((totals.conflicts, totals.merged, totals.kept), (1, 0, 1));
    assert_eq!(read(&card, "a.ini"), "one\nmine\n");
    assert_eq!(read(&card, "b.ini"), "X\ny\nz\n");
}

#[test]
fn without_a_kept_ancestor_or_text_nothing_is_merged() {
    let work = Workspace::new();
    let card = card(&work);
    let v1 = r#"a: {inline: "one\ntwo\n", to: /a.ini}
b: {inline_b64: AAEC, to: /b.bin}"#;
    compare(&work, &card, v1).sync(&Quiet, false).unwrap();
    fs::write(card.join("a.ini"), "ONE\ntwo\n").unwrap();
    fs::write(card.join("b.bin"), [0, 1, 3]).unwrap();
    fs::remove_file(card.join(".parmentier/texts.json.xz")).unwrap();

    let v2 = r#"a: {inline: "one\nTWO\n", to: /a.ini}
b: {inline_b64: AAEE, to: /b.bin}"#;
    let both = State::Conflict(Conflict::BothChanged);
    assert_eq!(
        states(&compare(&work, &card, v2)),
        [("/a.ini".to_owned(), both), ("/b.bin".to_owned(), both)]
    );
}

#[test]
fn a_folder_s_files_are_compared_one_by_one() {
    let work = Workspace::new();
    let card = card(&work);
    work.file("d/a.txt", b"a1");
    work.file("d/b.txt", b"b1");
    work.file("d/c.txt", b"c1");
    let packages = "a: {path: d/, unpack: /d}";
    compare(&work, &card, packages).sync(&Quiet, false).unwrap();
    fs::write(work.dir.path().join("d/a.txt"), "a2").unwrap();
    fs::write(card.join("d/b.txt"), "b on the card").unwrap();
    fs::remove_file(work.dir.path().join("d/c.txt")).unwrap();
    let comparison = compare(&work, &card, packages);
    assert_eq!(
        states(&comparison),
        [
            ("/d/a.txt".to_owned(), State::Replaced),
            ("/d/b.txt".to_owned(), State::KeptChanged),
            ("/d/c.txt".to_owned(), State::Removed),
        ]
    );
    comparison.sync(&Quiet, false).unwrap();
    assert_eq!(read(&card, "d/a.txt"), "a2");
    assert_eq!(read(&card, "d/b.txt"), "b on the card");
    assert!(!card.join("d/c.txt").exists());
}
