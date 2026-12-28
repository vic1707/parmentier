// SPDX-License-Identifier: 0BSD
//! `parm diff` and `parm sync` on a card.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{fs, path::Path, process::Command};

use tempfile::TempDir;

/// A recipe with a part, and `hekate`'s files as `ini` and `payload` say.
fn recipe(version: &str, ini: &str, payload: &str) -> String {
    format!(
        "parmentier: 1
targets:
  sd:
    profile: fat32
    packages:
      hekate:
        x-version: {version}
        files:
          /bootloader/hekate_ipl.ini: {{inline: \"{ini}\"}}
          /payload.bin: {{inline: {payload}}}
    parts:
      mk8:
        packages:
          ctgp-dx: {{inline: ctgp, to: /mk8/ctgp.txt}}
"
    )
}

/// Runs `parm` in `work`: its success, stdout and stderr.
fn parm(work: &Path, args: &[&str]) -> (bool, String, String) {
    parm_with(work, args, &[])
}

/// Runs `parm` in `work` with the environment variables `vars`.
fn parm_with(work: &Path, args: &[&str], vars: &[(&str, &str)]) -> (bool, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_parm"))
        .args(args)
        .current_dir(work)
        .env_remove("PARMENTIER_CACHE")
        .env_remove("PARMENTIER_DIFF")
        .envs(vars.iter().copied())
        .output()
        .unwrap();
    (
        output.status.success(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

/// A card synced from the recipe, then its hekate_ipl.ini changed.
fn changed_card() -> TempDir {
    let work = TempDir::new().unwrap();
    let dir = work.path();
    fs::create_dir(dir.join("card")).unwrap();
    fs::write(dir.join("r.yml"), recipe("6.5.5", "autoboot=0", "hekate")).unwrap();
    let (ok, _, err) = parm(dir, &["sync", "r.yml", "card", "-q"]);
    assert!(ok, "{err}");
    fs::write(dir.join("card/bootloader/hekate_ipl.ini"), "autoboot=1").unwrap();
    work
}

#[cfg(unix)]
#[test]
fn content_runs_the_user_s_diff_tool_on_read_only_copies() {
    let work = changed_card();
    let dir = work.path();
    // Prints each file's path, its text, and whether it can be written, then
    // exits with 1, as diff tools do when files differ.
    fs::write(
        dir.join("tool.sh"),
        r#"for f in "$@"; do
  printf '%s\n' "$f"; cat "$f"; printf '\n'
  [ -w "$f" ] && printf 'writable\n'
done
exit 1
"#,
    )
    .unwrap();
    // The tool runs in a temporary folder: its path must not be relative.
    let tool = format!("sh {}", dir.join("tool.sh").display());
    let vars = [("PARMENTIER_DIFF", tool.as_str())];
    let (ok, out, err) = parm_with(dir, &["diff", "r.yml", "card", "--content"], &vars);
    assert!(ok, "{err}");
    assert!(
        out.contains("card/hekate_ipl.ini\nautoboot=1\nrecipe/hekate_ipl.ini\nautoboot=0\n"),
        "{out}"
    );
    assert!(!out.contains("writable") && !out.contains("@@"), "{out}");
    // Without --content, the tool is not run.
    let (ok, out, _) = parm_with(dir, &["diff", "r.yml", "card"], &vars);
    assert!(ok && !out.contains("hekate_ipl.ini\nautoboot"), "{out}");
}

#[test]
fn a_diff_tool_that_cannot_run_is_an_error() {
    let work = changed_card();
    let vars = [("PARMENTIER_DIFF", "no-such-diff-tool --flag")];
    let (ok, _, err) = parm_with(work.path(), &["diff", "r.yml", "card", "--content"], &vars);
    assert!(!ok);
    assert!(
        err.contains("cannot run PARMENTIER_DIFF's no-such-diff-tool"),
        "{err}"
    );
}

#[test]
fn sync_tells_the_recipe_s_changes_from_the_card_s() {
    let work = TempDir::new().unwrap();
    let dir = work.path();
    fs::create_dir(dir.join("card")).unwrap();
    fs::write(dir.join("r.yml"), recipe("6.5.5", "autoboot=0", "hekate")).unwrap();

    let (ok, out, _) = parm(dir, &["diff", "r.yml", "card"]);
    assert!(ok);
    assert_eq!(
        out,
        "sd › hekate 6.5.5: missing (2 files)
sd › mk8 › ctgp-dx: missing (1 file)
sd: 3 missing
"
    );
    let (ok, out, _) = parm(dir, &["diff", "r.yml", "card", "-v"]);
    assert!(ok);
    assert_eq!(
        out,
        "sd › hekate 6.5.5: 2 missing
  missing /bootloader/hekate_ipl.ini
  missing /payload.bin
sd › mk8 › ctgp-dx: 1 missing
  missing /mk8/ctgp.txt
sd: 3 missing
"
    );
    let (ok, out, _) = parm(dir, &["diff", "r.yml", "card", "-q"]);
    assert!(ok);
    assert_eq!(out, "sd: 3 missing\n");
    let (ok, _, err) = parm(dir, &["sync", "r.yml", "card", "--dry-run"]);
    assert!(ok && err.contains("dry run"), "{err}");
    assert!(!dir.join("card/payload.bin").exists());
    let (ok, out, err) = parm(dir, &["sync", "r.yml", "card", "-q"]);
    assert!(ok, "{err}");
    assert_eq!(out, "sd: 3 missing\n");
    assert!(dir.join("card/.parmentier/manifest.json").exists());

    fs::write(dir.join("card/bootloader/hekate_ipl.ini"), "autoboot=1").unwrap();
    fs::write(
        dir.join("r.yml"),
        recipe("6.5.6", "autoboot=0\\nbootwait=3", "new"),
    )
    .unwrap();
    let (ok, out, _) = parm(dir, &["diff", "r.yml", "card", "--content"]);
    assert!(ok);
    assert!(
        out.contains("sd › hekate 6.5.5 → 6.5.6: 1 outdated, 1 conflict"),
        "{out}"
    );
    assert!(out.contains("    -autoboot=1"), "{out}");
    assert!(out.contains("    +bootwait=3"), "{out}");
    let (ok, out, err) = parm(dir, &["sync", "r.yml", "card", "--dry-run"]);
    assert!(ok, "{err}");
    assert!(
        out.contains("conflicts, left as on the card:\n  /bootloader/hekate_ipl.ini (sd › hekate): changed by the recipe and on the card\n"),
        "{out}"
    );
    assert!(
        out.contains("sync --force replaces them with the recipe's files, --take recipe:/bootloader/hekate_ipl.ini one"),
        "{out}"
    );
    assert_eq!(
        fs::read_to_string(dir.join("card/payload.bin")).unwrap(),
        "hekate"
    );

    let (ok, out, err) = parm(
        dir,
        &[
            "sync",
            "r.yml",
            "card",
            "--take",
            "card:/bootloader/hekate_ipl.ini",
        ],
    );
    assert!(ok, "{err}");
    assert_eq!(
        out,
        "sd › hekate 6.5.5 → 6.5.6: 1 outdated, 1 kept as on the card
  kept /bootloader/hekate_ipl.ini: changed by the recipe and on the card, settled for the card
  outdated /payload.bin
sd: 1 outdated, 1 kept as on the card
"
    );
    assert_eq!(
        fs::read_to_string(dir.join("card/payload.bin")).unwrap(),
        "new"
    );
    let (ok, out, _) = parm(dir, &["diff", "r.yml", "card"]);
    assert!(ok);
    assert_eq!(out, "sd: the card holds the recipe's tree\n");

    // The recipe changes the file the card kept: a conflict, which a sync
    // leaves as on the card, and --force settles for the recipe.
    fs::write(dir.join("r.yml"), recipe("6.5.6", "autoboot=0", "new")).unwrap();
    let (ok, out, err) = parm(dir, &["sync", "r.yml", "card", "-q"]);
    assert!(ok, "{err}");
    assert!(out.ends_with("sd: 1 conflict\n"), "{out}");
    assert_eq!(
        fs::read_to_string(dir.join("card/bootloader/hekate_ipl.ini")).unwrap(),
        "autoboot=1"
    );
    let (ok, out, err) = parm(dir, &["sync", "r.yml", "card", "--force", "-q"]);
    assert!(ok, "{err}");
    assert_eq!(out, "sd: 1 outdated\n");
    assert_eq!(
        fs::read_to_string(dir.join("card/bootloader/hekate_ipl.ini")).unwrap(),
        "autoboot=0"
    );

    let dropped = recipe("6.5.6", "autoboot=0", "new");
    let dropped = &dropped[..dropped.find("    parts:").unwrap()];
    fs::write(dir.join("dropped.yml"), dropped).unwrap();
    let (ok, out, _) = parm(dir, &["diff", "dropped.yml", "card"]);
    assert!(ok);
    assert_eq!(
        out,
        "sd › mk8 › ctgp-dx: dropped by the recipe (1 file)\nsd: 1 dropped\n"
    );

    let (ok, _, err) = parm(dir, &["sync", "r.yml", "card", "--take", "both"]);
    assert!(!ok);
    assert!(err.contains("\"both\" is not recipe or card"), "{err}");
}

#[test]
fn prune_removes_what_diff_untracked_lists() {
    let work = TempDir::new().unwrap();
    let dir = work.path();
    fs::create_dir(dir.join("card")).unwrap();
    fs::write(
        dir.join("r.yml"),
        "parmentier: 1
targets:
  sd:
    profile: fat32
    ignore: [/Nintendo]
    packages:
      hekate: {inline: hekate, to: /payload.bin}
",
    )
    .unwrap();
    for (path, text) in [
        ("card/emuMMC/a", "a"),
        ("card/emuMMC/b", "b"),
        ("card/old.nro", "old"),
        ("card/Nintendo/save", "save"),
    ] {
        fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
        fs::write(dir.join(path), text).unwrap();
    }

    let (ok, out, _) = parm(dir, &["diff", "r.yml", "card", "--untracked"]);
    assert!(ok);
    assert_eq!(
        out,
        "sd › hekate: missing (1 file)
untracked:
  /emuMMC/ (2 files)
  /old.nro
sd: 1 missing, 3 untracked
"
    );
    let (ok, out, _) = parm(dir, &["diff", "r.yml", "card"]);
    assert!(ok);
    assert_eq!(out, "sd › hekate: missing (1 file)\nsd: 1 missing\n");

    let (ok, out, _) = parm(dir, &["sync", "r.yml", "card", "--prune", "--dry-run"]);
    assert!(ok);
    assert!(out.contains("untracked, which --prune removes:"), "{out}");
    assert!(dir.join("card/old.nro").exists());
    let (ok, _, err) = parm(dir, &["sync", "r.yml", "card", "--prune", "-q"]);
    assert!(ok, "{err}");
    assert!(!dir.join("card/emuMMC").exists());
    assert!(!dir.join("card/old.nro").exists());
    assert!(dir.join("card/Nintendo/save").exists());
    let (ok, out, _) = parm(dir, &["diff", "r.yml", "card", "--untracked"]);
    assert!(ok);
    assert_eq!(out, "sd: the card holds the recipe's tree\n");
}

#[test]
fn adopt_prints_a_package_for_the_card_s_files() {
    let work = TempDir::new().unwrap();
    let dir = work.path();
    let mut recipe = "parmentier: 1
targets:
  sd:
    profile: fat32
    ignore: [/Nintendo]
    packages:
      hekate: {inline: hekate, to: /payload.bin}
"
    .to_owned();
    fs::write(dir.join("r.yml"), &recipe).unwrap();
    let big = vec![b'x'; 65 * 1024];
    for (path, bytes) in [
        (
            "card/bootloader/nyx.ini",
            &b"[config]\r\nthemecolor=167\r\n"[..],
        ),
        ("card/bootloader/res/icon.bin", b"\x00\x01\x02"),
        ("card/Nintendo/save", b"save"),
        ("card/big.txt", &big),
    ] {
        fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
        fs::write(dir.join(path), bytes).unwrap();
    }

    let (ok, out, err) = parm(dir, &["adopt", "r.yml", "card", "/BootLoader/nyx.ini"]);
    assert!(ok, "{err}");
    assert_eq!(
        out,
        "nyx-ini:
    files:
        /bootloader/nyx.ini:
            inline: |
                [config]
                themecolor=167
            newline: crlf
"
    );
    // Pasted under the target's packages, it places the card's file.
    for line in out.lines() {
        recipe.push_str(&format!("      {line}\n"));
    }
    fs::write(dir.join("r.yml"), &recipe).unwrap();
    let (ok, out, err) = parm(dir, &["diff", "r.yml", "card", "--untracked"]);
    assert!(ok, "{err}");
    assert!(out.contains("sd › nyx-ini: in place (1 file)\n"), "{out}");
    assert!(!out.contains("nyx.ini"), "{out}");

    // A folder adopts its untracked files; --local copies them.
    let (ok, out, err) = parm(
        dir,
        &[
            "adopt",
            "r.yml",
            "card",
            "/bootloader/",
            "--local",
            "files",
            "--name",
            "nyx",
        ],
    );
    assert!(ok, "{err}");
    assert_eq!(
        out,
        "nyx:
    files:
        /bootloader/res/icon.bin:
            path: files/bootloader/res/icon.bin
"
    );
    assert_eq!(
        fs::read(dir.join("files/bootloader/res/icon.bin")).unwrap(),
        b"\x00\x01\x02"
    );
    fs::write(dir.join("files/bootloader/res/icon.bin"), "other").unwrap();
    let (ok, _, err) = parm(
        dir,
        &["adopt", "r.yml", "card", "/bootloader", "--local", "files"],
    );
    assert!(!ok);
    assert!(
        err.contains("differs from the card's /bootloader/res/icon.bin"),
        "{err}"
    );

    for (path, error) in [
        (
            "/payload.bin",
            "/payload.bin is the recipe's, or a sync placed it",
        ),
        ("/Nintendo/save", "no untracked file at /Nintendo/save"),
        ("big.txt", "big.txt is not from the card's root"),
        (
            "/big.txt",
            "/big.txt holds 66560 bytes, more than a recipe keeps inline (64 KiB)",
        ),
    ] {
        let (ok, _, err) = parm(dir, &["adopt", "r.yml", "card", path]);
        assert!(!ok);
        assert!(err.contains(error), "{err}");
    }
}

#[test]
fn diff_shows_what_a_merge_writes() {
    let work = TempDir::new().unwrap();
    let dir = work.path();
    fs::create_dir(dir.join("card")).unwrap();
    fs::write(
        dir.join("r.yml"),
        recipe(
            "6.5.5",
            "[config]\\nautoboot=0\\n\\nbootwait=3\\n",
            "hekate",
        ),
    )
    .unwrap();
    let (ok, _, err) = parm(dir, &["sync", "r.yml", "card", "-q"]);
    assert!(ok, "{err}");
    let ini = dir.join("card/bootloader/hekate_ipl.ini");
    fs::write(&ini, "[config]\nautoboot=1\n\nbootwait=3\n").unwrap();
    fs::write(
        dir.join("r.yml"),
        recipe(
            "6.5.6",
            "[config]\\nautoboot=0\\n\\nbootwait=1\\n",
            "hekate",
        ),
    )
    .unwrap();

    let (ok, out, err) = parm(dir, &["diff", "r.yml", "card", "--content"]);
    assert!(ok, "{err}");
    assert_eq!(
        out,
        "sd › hekate 6.5.5 → 6.5.6: 1 merged
  merged /bootloader/hekate_ipl.ini: changed by the recipe and on the card, on lines apart
    --- card /bootloader/hekate_ipl.ini
    +++ merged /bootloader/hekate_ipl.ini
    @@ -1,4 +1,4 @@
     [config]
     autoboot=1
     \n    -bootwait=3
    +bootwait=1
sd: 1 merged
"
    );
    let (ok, out, err) = parm(dir, &["sync", "r.yml", "card", "-q"]);
    assert!(ok, "{err}");
    assert_eq!(out, "sd: 1 merged\n");
    assert_eq!(
        fs::read_to_string(&ini).unwrap(),
        "[config]\nautoboot=1\n\nbootwait=1\n"
    );
}

#[test]
fn adopt_local_places_a_whole_folder_as_one() {
    let work = TempDir::new().unwrap();
    let dir = work.path();
    let mut recipe = "parmentier: 1
targets:
  sd:
    profile: fat32
    packages:
      hekate: {inline: hekate, to: /payload.bin}
"
    .to_owned();
    fs::write(dir.join("r.yml"), &recipe).unwrap();
    for path in [
        "card/switch/app/a.json",
        "card/switch/app/b.json",
        "card/x/1.txt",
        "card/x/2.txt",
        "files/x/3.txt",
    ] {
        fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
        fs::write(dir.join(path), path).unwrap();
    }

    let (ok, out, err) = parm(
        dir,
        &["adopt", "r.yml", "card", "/switch/app", "--local", "files"],
    );
    assert!(ok, "{err}");
    assert_eq!(
        out,
        "app:\n    path: files/switch/app/\n    unpack: /switch/app\n"
    );
    for line in out.lines() {
        recipe.push_str(&format!("      {line}\n"));
    }
    fs::write(dir.join("r.yml"), &recipe).unwrap();
    let (ok, out, err) = parm(dir, &["diff", "r.yml", "card", "--untracked"]);
    assert!(ok, "{err}");
    assert!(out.contains("sd › app: in place (2 files)\n"), "{out}");

    // files/x holds another file: a folder would place it too.
    let (ok, out, err) = parm(dir, &["adopt", "r.yml", "card", "/x", "--local", "files"]);
    assert!(ok, "{err}");
    assert!(out.starts_with("1-txt:\n    files:\n"), "{out}");
}
