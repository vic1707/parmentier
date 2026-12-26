// SPDX-License-Identifier: 0BSD
//! `apps` through the whole pipeline, and in the schema.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    collections::BTreeMap,
    fs,
    io::{Cursor, Write},
    path::{Path, PathBuf},
};

use apps_generator::Apps;
use parmentier_core::{
    Cache, ErrorKind, Network, Options, Quiet, Recipe,
    generator::{Derive, Derived, Generator},
    plan::{PackagePlan, PlanCx},
    recipe::{
        Name,
        package::Source,
        path::{DirPath, FilePath, TreePath},
        source::{ArchivePath, LocalPath, Newline},
    },
    schema::json_schema_with,
    tree::Tree,
};
use serde_json::Value;
use tempfile::TempDir;
use zip::{ZipWriter, write::SimpleFileOptions};

fn zip(files: &[&str]) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for name in files {
        writer
            .start_file(*name, SimpleFileOptions::default())
            .unwrap();
        writer.write_all(name.as_bytes()).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// A Generator whose settings are not packages: `motd: TEXT` writes
/// `/motd.txt`, with CRLF line ends.
#[derive(Debug)]
struct Motd;

impl Generator for Motd {
    const KEY: &'static str = "motd";
    type Settings = String;

    fn plan(text: &String, cx: &mut PlanCx<'_>) -> parmentier_core::Result<Vec<PackagePlan>> {
        let failed = |error: String| ErrorKind::Recipe(error);
        let name = Name::try_from("motd".to_owned()).map_err(|e| failed(e.to_string()))?;
        let to = FilePath::try_from("/motd.txt".to_owned()).map_err(|e| failed(e.to_string()))?;
        let source = Source::Inline {
            inline: text.clone(),
            newline: Newline::Crlf,
            transform: None,
        };
        Ok(vec![cx.files(&name, &[(to, source)])?])
    }
}

/// A Generator that derives a file from others: `joined: [FILE, …]` writes
/// their bytes one after another to /joined.bin, and keeps /empty/. A
/// `ZIP:MEMBER` input reads one member of a zip.
#[derive(Debug)]
struct Joined;

#[derive(Debug)]
struct Join;

impl Derive for Join {
    fn derive(&self, inputs: &[Vec<u8>]) -> Result<Derived, String> {
        if inputs.is_empty() {
            return Err("nothing to join".into());
        }
        Ok(Derived {
            files: vec![(
                FilePath::try_from("/joined.bin".to_owned()).map_err(|e| e.to_string())?,
                inputs.concat(),
            )],
            folders: vec![DirPath::try_from("/empty".to_owned()).map_err(|e| e.to_string())?],
        })
    }

    fn check(&self, tree: &Tree) -> Result<(), String> {
        match tree.file(&TreePath::parse("forbidden.txt")?) {
            Some(_) => Err("/forbidden.txt is in the way".into()),
            None => Ok(()),
        }
    }

    fn describe(&self) -> Value {
        Value::from("join")
    }
}

impl Generator for Joined {
    const KEY: &'static str = "joined";
    type Settings = Vec<String>;

    fn plan(
        inputs: &Vec<String>,
        cx: &mut PlanCx<'_>,
    ) -> parmentier_core::Result<Vec<PackagePlan>> {
        let failed = |error: String| ErrorKind::Recipe(error);
        let name = Name::try_from("joined".to_owned()).map_err(|e| failed(e.to_string()))?;
        let sources = inputs
            .iter()
            .map(|input| {
                let (path, member) = match input.split_once(':') {
                    Some((path, member)) => (path, Some(member)),
                    None => (input.as_str(), None),
                };
                Ok(Source::Path {
                    path: LocalPath::try_from(PathBuf::from(path))
                        .map_err(|e| failed(e.to_string()))?,
                    sha256: None,
                    member: member
                        .map(|member| ArchivePath::try_from(member.to_owned()))
                        .transpose()
                        .map_err(|e| failed(e.to_string()))?,
                    transform: None,
                })
            })
            .collect::<parmentier_core::Result<Vec<_>>>()?;
        Ok(vec![cx.derived(&name, &sources, Join)?])
    }
}

/// Builds `targets` (the recipe's lines after `targets:`) from a folder
/// holding the test archives.
fn build(targets: &str) -> Result<BTreeMap<String, String>, String> {
    let work = TempDir::new().unwrap();
    let archives: [(&str, &[&str]); 3] = [
        (
            "cleanrip.zip",
            &["apps/cleanrip/boot.dol", "apps/cleanrip/meta.xml"],
        ),
        (
            "pplus.zip",
            &[
                "pplus/apps/project+/boot.elf",
                "pplus/apps/launcher/boot.dol",
                "pplus/readme.txt",
            ],
        ),
        ("loose.zip", &["app/boot.dol", "extra/readme.txt"]),
    ];
    for (name, files) in archives {
        fs::write(work.path().join(name), zip(files)).unwrap();
    }
    let text = format!("parmentier: 1\ntargets:\n{targets}");
    let recipe =
        Recipe::parse_with::<(Apps, Motd, Joined)>(&text).map_err(|error| error.to_string())?;
    let out = work.path().join("out");
    let cache = Cache::temporary().unwrap();
    let options = Options {
        base: work.path(),
        target: Some("sd"),
        cache: &cache,
        network: Network::Offline,
        observer: &Quiet,
        lock: None,
    };
    parmentier_core::build(&recipe, &out, &options).map_err(|error| error.to_string())?;
    Ok(files(&out, &out))
}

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

fn files(root: &Path, folder: &Path) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() && fs::read_dir(&path).unwrap().next().is_none() {
            let name = relative(&path, root);
            found.insert(format!("{name}/"), String::new());
        } else if path.is_dir() {
            found.extend(files(root, &path));
        } else {
            let name = relative(&path, root);
            found.insert(name, fs::read_to_string(&path).unwrap());
        }
    }
    found
}

#[test]
fn apps_build_through_the_whole_pipeline() {
    let built = build(
        "  sd:
    profile: fat32
    packages:
      readme: {inline: hi, to: /readme.txt}
    apps:
      cleanrip: {path: cleanrip.zip}
      project+: {path: pplus.zip, folder: '*/apps/project+'}
      nintendont:
        files:
          boot.dol: {inline: dol}
          meta.xml: {inline: <app/>}
        post: tree:write('/apps/nintendont/made.txt', 'by a hook')
    motd: \"hello\\nthere\"
",
    )
    .unwrap();
    let expected = [
        ("apps/cleanrip/boot.dol", "apps/cleanrip/boot.dol"),
        ("apps/cleanrip/meta.xml", "apps/cleanrip/meta.xml"),
        ("apps/nintendont/boot.dol", "dol"),
        ("apps/nintendont/made.txt", "by a hook"),
        ("apps/nintendont/meta.xml", "<app/>"),
        ("apps/project+/boot.elf", "pplus/apps/project+/boot.elf"),
        ("motd.txt", "hello\r\nthere"),
        ("readme.txt", "hi"),
    ];
    let expected: BTreeMap<String, String> = expected
        .into_iter()
        .map(|(path, bytes)| (path.to_owned(), bytes.to_owned()))
        .collect();
    assert_eq!(built, expected);
}

#[test]
fn an_app_needs_one_boot_folder() {
    let target = |app: &str| format!("  sd:\n    profile: fat32\n    apps:\n      x: {app}\n");
    let error = build(&target("{path: pplus.zip}")).unwrap_err();
    assert_eq!(
        error,
        "sd › apps › x (line 6): the archive holds several app folders (pplus/apps/launcher/, pplus/apps/project+/): choose one with `folder`"
    );
    let error = build(&target("{path: loose.zip}")).unwrap_err();
    assert!(
        error.ends_with(
            "extra/readme.txt is outside the app's folder: choose the folder with `folder`"
        ),
        "{error}"
    );
    let error = build(&target("{files: {meta.xml: {inline: x}}}")).unwrap_err();
    assert_eq!(
        error,
        "sd › apps › x (line 6): /apps/x holds no boot.dol or boot.elf"
    );
    // The check runs after the hooks.
    let error = build(&target(
        "{path: cleanrip.zip, post: \"tree:remove('/apps/x/boot.dol')\"}",
    ))
    .unwrap_err();
    assert!(
        error.ends_with("/apps/x holds no boot.dol or boot.elf"),
        "{error}"
    );
    let error = build(&target("{folder: x, files: {boot.dol: {inline: x}}}")).unwrap_err();
    assert!(error.contains("give the archive"), "{error}");
}

#[test]
fn errors_inside_apps_keep_their_line() {
    let error = build(
        "  sd:\n    profile: fat32\n    apps:\n      cleanrip: {path: cleanrip.zip}\n      Bad: {path: cleanrip.zip}\n",
    )
    .unwrap_err();
    assert!(error.starts_with("line 7: "), "{error}");
    let error = build(
        "  sd:\n    profile: fat32\n    apps:\n      cleanrip: {path: cleanrip.zip}\n    appz: {}\n",
    )
    .unwrap_err();
    assert_eq!(
        error,
        "line 7: unknown key `appz`: a target takes profile, collisions, packages, parts, ignore, apps, motd, joined; your own keys start with x-"
    );
    // A part takes the Generators' keys, and names its packages.
    let error = build(
        "  sd:\n    profile: fat32\n    parts:\n      wii:\n        apps:\n          cleanrip: {path: cleanrip.zip}\n          Bad: {path: cleanrip.zip}\n",
    )
    .unwrap_err();
    assert!(error.starts_with("line 9: "), "{error}");
    let error = build(
        "  sd:\n    profile: fat32\n    packages:\n      cleanrip: {inline: a, to: /a}\n    parts:\n      wii:\n        apps:\n          cleanrip: {path: cleanrip.zip}\n",
    )
    .unwrap_err();
    assert!(
        error.starts_with("sd › wii › apps › cleanrip (line 10): two packages are named cleanrip"),
        "{error}"
    );
    // An app takes your own keys too.
    build("  sd:\n    profile: fat32\n    apps:\n      cleanrip: {path: cleanrip.zip, x-version: 2.1.0}\n")
        .unwrap();
    let error = build("  sd:\n    profile: fat32\n    packages:\n      x: {inline: a, to: /a}\n    apps:\n      x: {path: cleanrip.zip}\n").unwrap_err();
    assert!(
        error.starts_with("sd › apps › x (line 8): two packages are named x"),
        "{error}"
    );
}

fn validator() -> (Value, jsonschema::Validator) {
    let schema: Value = serde_json::from_str(&json_schema_with::<(Apps,)>()).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    (schema, validator)
}

fn recipe(apps: &str) -> String {
    format!("parmentier: 1\ntargets:\n  sd:\n    profile: fat32\n    apps:\n      {apps}\n")
}

#[test]
fn the_schema_holds_apps() {
    let (schema, validator) = validator();
    let target = &schema["$defs"]["Target"];
    assert_eq!(
        target["properties"]["apps"]["additionalProperties"],
        serde_json::json!({"$ref": "#/$defs/App"}),
        "{target:#}"
    );
    assert!(schema["$defs"]["App"]["properties"]["folder"].is_object());
    assert_eq!(
        target["anyOf"],
        serde_json::json!([{"required": ["packages"]}, {"required": ["parts"]}, {"required": ["apps"]}])
    );
    let part = &schema["$defs"]["Part"];
    assert_eq!(
        part["anyOf"],
        serde_json::json!([{"required": ["packages"]}, {"required": ["apps"]}])
    );
    assert!(part["properties"]["apps"].is_object(), "{part:#}");
    let accepted = [
        recipe("x: {path: a.zip}"),
        recipe("x: {path: a.zip, folder: '*/apps/x'}"),
        recipe("x: {files: {boot.dol: {inline: x}}}"),
        recipe("x: {github: {repo: o/r, tag: v1, asset: a.zip}, transform: 'return ...'}"),
    ];
    for yaml in accepted {
        assert!(
            Recipe::parse_with::<(Apps,)>(&yaml).is_ok(),
            "the parser refuses\n{yaml}"
        );
        let json: Value = serde_saphyr::from_str(&yaml).unwrap();
        assert!(validator.is_valid(&json), "the schema refuses\n{yaml}");
    }
    let refused = [
        ("a placement", recipe("x: {path: a.zip, unpack: /}")),
        ("inline text", recipe("x: {inline: hi}")),
        ("a member", recipe("x: {path: a.zip, member: boot.dol}")),
        (
            "an absolute files key",
            recipe("x: {files: {/boot.dol: {inline: x}}}"),
        ),
        ("an unknown key", recipe("x: {path: a.zip, foldr: x}")),
        ("a bad name", recipe("X: {path: a.zip}")),
        (
            "no apps",
            "parmentier: 1\ntargets: {sd: {profile: fat32, apps: {}}}".to_owned(),
        ),
    ];
    for (rule, yaml) in refused {
        assert!(
            Recipe::parse_with::<(Apps,)>(&yaml).is_err(),
            "the parser accepts {rule}"
        );
        let json: Value = serde_saphyr::from_str(&yaml).unwrap();
        assert!(!validator.is_valid(&json), "the schema accepts {rule}");
    }
    // Without the Generator, `apps` is unknown.
    assert!(Recipe::parse(&recipe("x: {path: a.zip}")).is_err());
}

#[test]
fn derived_files_are_placed_from_their_inputs() {
    let built = build(
        "  sd:
    profile: fat32
    joined: ['cleanrip.zip:apps/cleanrip/boot.dol', 'loose.zip:extra/readme.txt']
",
    )
    .unwrap();
    assert_eq!(
        built["joined.bin"],
        "apps/cleanrip/boot.dolextra/readme.txt"
    );
    assert_eq!(built["empty/"], "");
    let error = build("  sd:\n    profile: fat32\n    joined: []\n").unwrap_err();
    assert!(error.starts_with("sd › joined"), "{error}");
    assert!(error.ends_with("nothing to join"), "{error}");
    let error = build(
        "  sd:\n    profile: fat32\n    collisions: error\n    packages:\n      a: {inline: x, to: /joined.bin}\n    joined: [loose.zip]\n",
    )
    .unwrap_err();
    assert!(error.contains("joined.bin"), "{error}");
    let error = build(
        "  sd:\n    profile: fat32\n    packages:\n      a: {inline: x, to: /forbidden.txt}\n    joined: [loose.zip]\n",
    )
    .unwrap_err();
    assert_eq!(
        error,
        "sd › joined › joined (line 7): /forbidden.txt is in the way"
    );
}
