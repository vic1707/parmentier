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
    let output = Command::new(env!("CARGO_BIN_EXE_parm"))
        .args(args)
        .current_dir(work)
        .env_remove("PARMENTIER_CACHE")
        .output()
        .unwrap();
    (
        output.status.success(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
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
        "sd › hekate 6.5.5: 2 added, the whole package
sd › mk8 › ctgp-dx: 1 added, the whole package
sd: 3 added
"
    );
    let (ok, out, _) = parm(dir, &["diff", "r.yml", "card", "-v"]);
    assert!(ok);
    assert_eq!(
        out,
        "sd › hekate 6.5.5: 2 added
  add /bootloader/hekate_ipl.ini
  add /payload.bin
sd › mk8 › ctgp-dx: 1 added
  add /mk8/ctgp.txt
sd: 3 added
"
    );
    let (ok, out, _) = parm(dir, &["diff", "r.yml", "card", "-q"]);
    assert!(ok);
    assert_eq!(out, "sd: 3 added\n");
    let (ok, _, err) = parm(dir, &["sync", "r.yml", "card", "--dry-run"]);
    assert!(ok && err.contains("dry run"), "{err}");
    assert!(!dir.join("card/payload.bin").exists());
    let (ok, out, err) = parm(dir, &["sync", "r.yml", "card", "-q"]);
    assert!(ok, "{err}");
    assert_eq!(out, "sd: 3 added\n");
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
        out.contains("sd › hekate 6.5.5 → 6.5.6: 1 replaced, 1 conflict"),
        "{out}"
    );
    assert!(out.contains("    -autoboot=1"), "{out}");
    assert!(out.contains("    +bootwait=3"), "{out}");
    let (ok, out, err) = parm(dir, &["sync", "r.yml", "card"]);
    assert!(!ok);
    assert!(err.contains("settle the conflicts first"), "{err}");
    assert!(
        out.contains("--take recipe:/bootloader/hekate_ipl.ini"),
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
        "sd › hekate 6.5.5 → 6.5.6: 1 replaced, 1 kept as on the card
  keep /bootloader/hekate_ipl.ini: changed by the recipe and on the card, settled for the card
  replace /payload.bin
sd: 1 replaced, 1 kept as on the card
"
    );
    assert_eq!(
        fs::read_to_string(dir.join("card/payload.bin")).unwrap(),
        "new"
    );
    let (ok, out, _) = parm(dir, &["diff", "r.yml", "card"]);
    assert!(ok);
    assert_eq!(out, "sd: the card holds the recipe's tree\n");

    let dropped = recipe("6.5.6", "autoboot=0\\nbootwait=3", "new");
    let dropped = &dropped[..dropped.find("    parts:").unwrap()];
    fs::write(dir.join("dropped.yml"), dropped).unwrap();
    let (ok, out, _) = parm(dir, &["diff", "dropped.yml", "card"]);
    assert!(ok);
    assert_eq!(
        out,
        "sd › mk8 › ctgp-dx: 1 removed, the whole package\nsd: 1 removed\n"
    );

    let (ok, _, err) = parm(dir, &["sync", "r.yml", "card", "--take", "both"]);
    assert!(!ok);
    assert!(err.contains("\"both\" is not recipe or card"), "{err}");
}
