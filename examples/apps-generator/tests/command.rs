// SPDX-License-Identifier: 0BSD
//! `apps-parm`: parmentier's command line, with the `apps` key.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    fs,
    process::{Command, Output},
};

use tempfile::TempDir;

/// `apps-parm` with `args`, in `folder`.
fn apps_parm(folder: &TempDir, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_apps-parm"))
        .args(args)
        .current_dir(folder.path())
        .env_remove("PARMENTIER_CACHE")
        .env("NO_COLOR", "1")
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// A folder holding `recipe.yaml` with these targets.
fn with_recipe(targets: &str) -> TempDir {
    let folder = TempDir::new().unwrap();
    fs::write(
        folder.path().join("recipe.yaml"),
        format!("parmentier: 1\ntargets:\n{targets}"),
    )
    .unwrap();
    folder
}

#[test]
fn the_command_is_named_by_its_program() {
    let folder = TempDir::new().unwrap();
    let output = apps_parm(&folder, &["--help"]);
    assert!(output.status.success());
    assert!(text(&output.stdout).contains("Usage: apps-parm"));
    let output = apps_parm(&folder, &["--version"]);
    assert_eq!(
        text(&output.stdout),
        format!("apps-parm {}\n", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn the_schema_holds_apps() {
    let folder = TempDir::new().unwrap();
    let output = apps_parm(&folder, &["schema"]);
    assert!(output.status.success());
    let schema: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(schema["$defs"]["App"].is_object());
    assert!(schema["$defs"]["Target"]["properties"]["apps"].is_object());
}

#[test]
fn check_reads_apps() {
    let folder = with_recipe(
        "  usb:
    profile: fat32
    apps:
      hello:
        files:
          boot.dol: {inline: x}
",
    );
    let output = apps_parm(&folder, &["check", "recipe.yaml"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        "usb › hello: to /apps/hello/boot.dol ← inline, 1 bytes\n"
    );
}

#[test]
fn errors_show_the_line_inside_apps() {
    let folder = with_recipe(
        "  usb:
    profile: fat32
    apps:
      hello:
        files:
          boot.dol: {inline: x}
        colour: red
",
    );
    let output = apps_parm(&folder, &["check", "recipe.yaml"]);
    assert!(!output.status.success());
    let stderr = text(&output.stderr);
    assert!(stderr.starts_with("error: "), "{stderr}");
    assert!(stderr.contains("unknown key `colour`"), "{stderr}");
    assert!(stderr.contains("--> recipe.yaml:"), "{stderr}");
}

#[test]
fn an_empty_apps_is_refused() {
    let folder = with_recipe("  usb:\n    profile: fat32\n    apps: {}\n");
    let output = apps_parm(&folder, &["check", "recipe.yaml"]);
    assert!(!output.status.success());
    let stderr = text(&output.stderr);
    assert!(
        stderr.starts_with("error: give at least one entry\n --> recipe.yaml:5:5"),
        "{stderr}"
    );
    assert!(stderr.contains("^^^^^^^^ usb › apps"), "{stderr}");
}

/// A program with a command line of its own, nesting parmentier's.
#[derive(clap::Parser)]
struct Host {
    #[command(subcommand)]
    command: HostCommand,
}

#[derive(clap::Subcommand)]
enum HostCommand {
    /// Builds the SD card.
    Sd(Box<parmentier::Cli>),
    /// Something else the program does.
    Nand,
}

#[test]
fn the_command_line_nests_in_another() {
    use clap::Parser;

    let folder = with_recipe(
        "  usb:\n    profile: fat32\n    apps:\n      a:\n        files:\n          boot.dol: {inline: x}\n",
    );
    let recipe = folder.path().join("recipe.yaml");
    let host = Host::try_parse_from(["host", "sd", "check", recipe.to_str().unwrap()]).unwrap();
    let HostCommand::Sd(cli) = host.command else {
        panic!("not sd");
    };
    cli.run::<(apps_generator::Apps,)>().unwrap();

    let host = Host::try_parse_from(["host", "sd", "--no-snippet", "check", "-"]).unwrap();
    assert!(matches!(host.command, HostCommand::Sd(_)));
    assert!(Host::try_parse_from(["host", "nand"]).is_ok());
}
