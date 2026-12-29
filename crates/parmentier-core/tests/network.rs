// SPDX-License-Identifier: 0BSD
//! Downloads and GitHub, against a local HTTPS or plain HTTP server.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use parmentier_core::{Lock, LockFile, Locked, Network, Options, Refresh, Sha256, Transport};
use sha1::{Digest, Sha1};
use support::{
    Workspace, files,
    server::{Reply, Server},
    snapshot,
};

fn sha256(bytes: &[u8]) -> String {
    Sha256::of(bytes).hex()
}

fn git_sha1(bytes: &[u8]) -> String {
    let mut digest = Sha1::new();
    digest.update(format!("blob {}\0", bytes.len()).as_bytes());
    digest.update(bytes);
    hex::encode(digest.finalize())
}

fn online(work: &Workspace, packages: &str, transport: &Transport) -> String {
    let error = work
        .build_online(packages, transport)
        .expect_err("the build must fail")
        .to_string();
    assert!(!work.out().exists());
    error
}

// ---- url ----

#[test]
fn downloads_once_then_builds_offline() {
    let server = Server::start();
    server.route("/f.bin", Reply::Ok(b"payload".to_vec()));
    let work = Workspace::new();
    let package = format!(
        "a: {{url: '{}', sha256: {}, to: /f.bin}}",
        server.url("/f.bin"),
        sha256(b"payload")
    );
    work.build_online(&package, &server.transport()).unwrap();
    assert_eq!(files(&work.out())["f.bin"], b"payload");
    std::fs::remove_dir_all(work.out()).unwrap();
    work.build("posix", &package).unwrap();
    work.build_online(&package, &server.transport())
        .unwrap_err();
    std::fs::remove_dir_all(work.out()).unwrap();
    work.build_online(&package, &server.transport()).unwrap();
    assert_eq!(server.requests().len(), 1, "the cache serves later builds");
}

#[test]
fn a_download_must_match_its_sha256() {
    let server = Server::start();
    server.route("/f.bin", Reply::Ok(b"tampered".to_vec()));
    let work = Workspace::new();
    let package = format!(
        "a: {{url: '{}', sha256: {}, to: /f.bin}}",
        server.url("/f.bin"),
        sha256(b"payload")
    );
    let error = online(&work, &package, &server.transport());
    assert!(error.contains("does not match its SHA-256"), "{error}");
    assert!(error.contains(&sha256(b"tampered")), "{error}");
    assert!(error.starts_with("t › a (line"), "{error}");
}

#[test]
fn follows_five_redirects_and_no_more() {
    let server = Server::start();
    server.route("/f.bin", Reply::Ok(b"payload".to_vec()));
    for hop in 1..=6 {
        let next = if hop == 1 {
            "/f.bin".to_owned()
        } else {
            format!("/r{}", hop - 1)
        };
        server.route(&format!("/r{hop}"), Reply::Redirect(next));
    }
    let package = |start: &str| {
        format!(
            "a: {{url: '{}', sha256: {}, to: /f.bin}}",
            server.url(start),
            sha256(b"payload")
        )
    };
    Workspace::new()
        .build_online(&package("/r5"), &server.transport())
        .unwrap();
    let error = online(&Workspace::new(), &package("/r6"), &server.transport());
    assert!(error.contains("more than five redirects"), "{error}");
}

#[test]
fn refuses_a_redirect_away_from_https() {
    let server = Server::start();
    server.route(
        "/f.bin",
        Reply::RedirectTo("http://127.0.0.1:1/f.bin".into()),
    );
    let package = format!(
        "a: {{url: '{}', sha256: {}, to: /f.bin}}",
        server.url("/f.bin"),
        sha256(b"x")
    );
    let error = online(&Workspace::new(), &package, &server.transport());
    assert!(error.contains("not plain HTTPS"), "{error}");
}

#[test]
fn downloads_over_plain_http_checked_by_its_sha256() {
    let server = Server::start_plain();
    server.route("/f.bin", Reply::Ok(b"payload".to_vec()));
    let work = Workspace::new();
    let package = |sha: &str| {
        format!(
            "a: {{url: '{}', sha256: {sha}, to: /f.bin}}",
            server.url("/f.bin")
        )
    };
    // No certificate is involved: the default transport does.
    let transport = Transport::default();
    work.build_online(&package(&sha256(b"payload")), &transport)
        .unwrap();
    assert_eq!(std::fs::read(work.out().join("f.bin")).unwrap(), b"payload");
    let error = online(&Workspace::new(), &package(&sha256(b"x")), &transport);
    assert!(error.contains("SHA-256"), "{error}");
}

#[test]
fn follows_plain_http_to_https_but_never_back() {
    let secure = Server::start();
    secure.route("/f.bin", Reply::Ok(b"payload".to_vec()));
    let plain = Server::start_plain();
    plain.route("/up", Reply::RedirectTo(secure.url("/f.bin")));
    plain.route("/f.bin", Reply::Ok(b"payload".to_vec()));
    secure.route("/down", Reply::RedirectTo(plain.url("/f.bin")));
    plain.route("/round", Reply::RedirectTo(secure.url("/down")));
    let package = |url: String| {
        format!(
            "a: {{url: '{url}', sha256: {}, to: /f.bin}}",
            sha256(b"payload")
        )
    };
    let work = Workspace::new();
    work.build_online(&package(plain.url("/up")), &secure.transport())
        .unwrap();
    for url in [secure.url("/down"), plain.url("/round")] {
        let error = online(&Workspace::new(), &package(url), &secure.transport());
        assert!(error.contains("not plain HTTPS"), "{error}");
    }
}

#[test]
fn names_the_http_status() {
    let server = Server::start();
    let package = format!(
        "a: {{url: '{}', sha256: {}, to: /f.bin}}",
        server.url("/missing"),
        sha256(b"x")
    );
    let error = online(&Workspace::new(), &package, &server.transport());
    assert!(error.contains("cannot download"), "{error}");
    assert!(error.contains("HTTP 404"), "{error}");
}

#[test]
fn trusts_only_the_given_roots() {
    let server = Server::start();
    server.route("/f.bin", Reply::Ok(b"payload".to_vec()));
    let other = Server::start();
    let package = format!(
        "a: {{url: '{}', sha256: {}, to: /f.bin}}",
        server.url("/f.bin"),
        sha256(b"payload")
    );
    let error = online(&Workspace::new(), &package, &other.transport());
    assert!(error.contains("cannot download"), "{error}");
}

// ---- github ----

fn release(server: &Server, assets: &[(&str, Option<&[u8]>)]) {
    let listed: Vec<serde_json::Value> = assets
        .iter()
        .map(|(name, digest)| {
            serde_json::json!({
                "name": name,
                "digest": digest.map(|bytes| format!("sha256:{}", sha256(bytes))),
            })
        })
        .collect();
    server.route(
        "/api/repos/o/r/releases/tags/v1",
        Reply::Ok(serde_json::to_vec(&serde_json::json!({"assets": listed})).unwrap()),
    );
}

#[test]
fn a_release_asset_uses_the_digest_github_states() {
    let server = Server::start();
    release(
        &server,
        &[("r-1.0.bin", Some(b"asset")), ("notes.txt", None)],
    );
    server.route(
        "/dl/o/r/releases/download/v1/r-1.0.bin",
        Reply::Ok(b"asset".to_vec()),
    );
    let work = Workspace::new();
    let transport = Transport {
        github_token: Some("secret".into()),
        ..server.transport()
    };
    work.build_online(
        "a: {github: {repo: o/r, tag: v1, asset: 'r-*.bin'}, to: /r.bin}",
        &transport,
    )
    .unwrap();
    assert_eq!(files(&work.out())["r.bin"], b"asset");
    // The token goes to the API only.
    for request in server.requests() {
        let expected = request
            .path
            .starts_with("/api/")
            .then(|| "Bearer secret".to_owned());
        assert_eq!(request.authorization, expected, "{}", request.path);
    }
}

#[test]
fn a_release_asset_must_match_the_digest() {
    let server = Server::start();
    release(&server, &[("r.bin", Some(b"asset"))]);
    server.route(
        "/dl/o/r/releases/download/v1/r.bin",
        Reply::Ok(b"changed".to_vec()),
    );
    let error = online(
        &Workspace::new(),
        "a: {github: {repo: o/r, tag: v1, asset: r.bin}, to: /r.bin}",
        &server.transport(),
    );
    assert!(error.contains("does not match its SHA-256"), "{error}");
    let error = online(
        &Workspace::new(),
        &format!(
            "a: {{github: {{repo: o/r, tag: v1, asset: r.bin}}, sha256: {}, to: /r.bin}}",
            sha256(b"other")
        ),
        &server.transport(),
    );
    assert!(error.contains("not the one GitHub states"), "{error}");
}

#[test]
fn an_asset_glob_matches_one_asset() {
    let server = Server::start();
    release(&server, &[("a.zip", None), ("b.zip", None)]);
    let error = online(
        &Workspace::new(),
        "a: {github: {repo: o/r, tag: v1, asset: '*.zip'}, unpack: /}",
        &server.transport(),
    );
    assert!(
        error.contains("matches several assets of the o/r release v1: a.zip, b.zip"),
        "{error}"
    );
    let error = online(
        &Workspace::new(),
        "a: {github: {repo: o/r, tag: v1, asset: '*.rar'}, unpack: /}",
        &server.transport(),
    );
    assert!(
        error.contains("no asset matching *.rar. Its assets: a.zip, b.zip"),
        "{error}"
    );
}

#[test]
fn an_asset_without_a_digest_needs_a_sha256() {
    let server = Server::start();
    release(&server, &[("r.bin", None)]);
    server.route(
        "/dl/o/r/releases/download/v1/r.bin",
        Reply::Ok(b"asset".to_vec()),
    );
    let error = online(
        &Workspace::new(),
        "a: {github: {repo: o/r, tag: v1, asset: r.bin}, to: /r.bin}",
        &server.transport(),
    );
    assert!(error.contains("give its sha256"), "{error}");
    Workspace::new()
        .build_online(
            &format!(
                "a: {{github: {{repo: o/r, tag: v1, asset: r.bin}}, sha256: {}, to: /r.bin}}",
                sha256(b"asset")
            ),
            &server.transport(),
        )
        .unwrap();
}

// ---- github_file ----

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

fn repository(server: &Server, file: &[u8], status: &str) {
    let tree = serde_json::json!({
        "truncated": false,
        "tree": [
            {"path": "dir", "mode": "040000", "type": "tree", "sha": git_sha1(b"")},
            {"path": "dir/a b.ini", "mode": "100644", "type": "blob", "sha": git_sha1(file), "size": file.len()},
            {"path": "link", "mode": "120000", "type": "blob", "sha": git_sha1(b"x"), "size": 1},
        ],
    });
    server.route(
        &format!("/api/repos/o/r/git/trees/{COMMIT}?recursive=1"),
        Reply::Ok(serde_json::to_vec(&tree).unwrap()),
    );
    server.route(
        &format!("/api/repos/o/r/compare/main...{COMMIT}?per_page=1"),
        Reply::Ok(format!("{{\"status\": \"{status}\"}}").into_bytes()),
    );
}

fn github_file(path: &str) -> String {
    format!(
        "a: {{github_file: {{repo: o/r, commit: {COMMIT}, path: '{path}', branch: main}}, to: /a.ini}}"
    )
}

#[test]
fn a_commit_file_is_checked_then_builds_offline() {
    let server = Server::start();
    repository(&server, b"[a]\n", "behind");
    server.route(
        &format!("/raw/o/r/{COMMIT}/dir/a%20b.ini"),
        Reply::Ok(b"[a]\n".to_vec()),
    );
    let work = Workspace::new();
    work.build_online(&github_file("dir/a b.ini"), &server.transport())
        .unwrap();
    assert_eq!(files(&work.out())["a.ini"], b"[a]\n");
    std::fs::remove_dir_all(work.out()).unwrap();
    work.build("posix", &github_file("dir/a b.ini")).unwrap();
}

#[test]
fn a_commit_file_must_be_what_the_commit_records() {
    let server = Server::start();
    repository(&server, b"[a]\n", "behind");
    server.route(
        &format!("/raw/o/r/{COMMIT}/dir/a%20b.ini"),
        Reply::Ok(b"[b]\n".to_vec()),
    );
    let error = online(
        &Workspace::new(),
        &github_file("dir/a b.ini"),
        &server.transport(),
    );
    assert!(
        error.contains("does not match the file the commit records"),
        "{error}"
    );
}

#[test]
fn a_commit_must_be_on_its_branch() {
    let server = Server::start();
    repository(&server, b"[a]\n", "diverged");
    let error = online(
        &Workspace::new(),
        &github_file("dir/a b.ini"),
        &server.transport(),
    );
    assert!(error.contains("is not on the branch main"), "{error}");
}

#[test]
fn a_commit_file_is_a_regular_file() {
    let server = Server::start();
    repository(&server, b"[a]\n", "behind");
    for (path, what) in [
        ("dir", "a folder"),
        ("link", "a symbolic link"),
        ("nope", "has no file nope"),
    ] {
        let error = online(&Workspace::new(), &github_file(path), &server.transport());
        assert!(error.contains(what), "{path}: {error}");
    }
}

#[test]
fn offline_needs_a_checked_commit_file() {
    let error = Workspace::new().fails("posix", &github_file("dir/a b.ini"));
    assert!(
        error.contains("has not been checked against its commit"),
        "{error}"
    );
    assert!(error.contains("offline"), "{error}");
}

// ---- google_drive ----

const DRIVE_ID: &str = "1IAOjlMG0AE7Gq8tiint5nRJvBG5FHPCP";

fn drive_path() -> String {
    format!("/drive/download?id={DRIVE_ID}&export=download&confirm=t")
}

fn drive_package(contents: &[u8]) -> String {
    format!(
        "a: {{google_drive: {DRIVE_ID}, sha256: {}, to: /f.bin}}",
        sha256(contents)
    )
}

#[test]
fn a_drive_file_downloads_once_then_builds_offline() {
    let server = Server::start();
    server.route(&drive_path(), Reply::Attachment(b"mod".to_vec()));
    let work = Workspace::new();
    let package = drive_package(b"mod");
    work.build_online(&package, &server.transport()).unwrap();
    assert_eq!(files(&work.out())["f.bin"], b"mod");
    std::fs::remove_dir_all(work.out()).unwrap();
    work.build("posix", &package).unwrap();
    assert_eq!(server.requests().len(), 1, "the cache serves later builds");
}

#[test]
fn a_drive_page_is_not_the_file() {
    let server = Server::start();
    server.route(
        &drive_path(),
        Reply::Ok(
            b"<html><head><title>Google Drive - Quota exceeded</title></head></html>".to_vec(),
        ),
    );
    let error = online(
        &Workspace::new(),
        &drive_package(b"mod"),
        &server.transport(),
    );
    assert!(error.contains("downloaded too often lately"), "{error}");
    assert!(!error.contains("SHA-256"), "{error}");
}

#[test]
fn a_missing_drive_file_is_named() {
    let server = Server::start();
    let error = online(
        &Workspace::new(),
        &drive_package(b"mod"),
        &server.transport(),
    );
    assert!(error.contains("no file has this id"), "{error}");
    let error = Workspace::new().fails("posix", &drive_package(b"mod"));
    assert!(
        error.contains(&format!("google_drive {DRIVE_ID} is not in the cache")),
        "{error}"
    );
}

#[test]
fn a_drive_file_must_match_its_sha256() {
    let server = Server::start();
    server.route(&drive_path(), Reply::Attachment(b"tampered".to_vec()));
    let error = online(
        &Workspace::new(),
        &drive_package(b"mod"),
        &server.transport(),
    );
    assert!(error.contains("does not match its SHA-256"), "{error}");
}

// ---- github_tree ----

fn warehouse(server: &Server) {
    let blob = |path: &str, mode: &str, contents: &[u8]| serde_json::json!({"path": path, "mode": mode, "type": "blob", "sha": git_sha1(contents), "size": contents.len()});
    let tree = serde_json::json!({
        "truncated": false,
        "tree": [
            {"path": "p", "mode": "040000", "type": "tree", "sha": git_sha1(b"")},
            blob("p/A/1.yaml", "100644", b"a1"),
            blob("p/A/2.yaml", "100644", b"a2"),
            blob("p/B/1.yaml", "100644", b"b1"),
            blob("p/B/run.sh", "100755", b"#!/bin/sh\n"),
            blob("p/C/1.yaml", "100644", b"c1"),
            blob("p/link.yaml", "120000", b"A/1.yaml"),
            {"path": "p/sub", "mode": "160000", "type": "commit", "sha": git_sha1(b"")},
        ],
    });
    server.route(
        &format!("/api/repos/o/r/git/trees/{COMMIT}?recursive=1"),
        Reply::Ok(serde_json::to_vec(&tree).unwrap()),
    );
    for (path, contents) in [
        ("p/A/1.yaml", &b"a1"[..]),
        ("p/A/2.yaml", b"a2"),
        ("p/B/1.yaml", b"b1"),
        ("p/B/run.sh", b"#!/bin/sh\n"),
        ("p/C/1.yaml", b"c1"),
    ] {
        server.route(
            &format!("/raw/o/r/{COMMIT}/{path}"),
            Reply::Ok(contents.to_vec()),
        );
    }
}

fn github_tree(glob: &str, placement: &str) -> String {
    format!("a: {{github_tree: {{repo: o/r, commit: {COMMIT}, path: '{glob}'}}, {placement}}}")
}

#[test]
fn a_tree_places_the_files_its_glob_matches_then_builds_offline() {
    let server = Server::start();
    warehouse(&server);
    let work = Workspace::new();
    let package = github_tree("p/{A,B}/*.yaml", "unpack: /");
    work.build_online(&package, &server.transport()).unwrap();
    let placed = files(&work.out());
    let names: Vec<&String> = placed.keys().collect();
    assert_eq!(names, ["p/A/1.yaml", "p/A/2.yaml", "p/B/1.yaml"]);
    assert_eq!(placed["p/B/1.yaml"], b"b1");
    let requests = server.requests().len();
    assert_eq!(requests, 4, "one listing and three files");
    std::fs::remove_dir_all(work.out()).unwrap();
    work.build("posix", &package).unwrap();
    std::fs::remove_dir_all(work.out()).unwrap();
    work.build_online(&package, &server.transport()).unwrap();
    assert_eq!(
        server.requests().len(),
        requests,
        "the cache serves later builds"
    );
}

#[test]
fn a_tree_keeps_executables_and_takes_extract_and_member() {
    let server = Server::start();
    warehouse(&server);
    let work = Workspace::new();
    work.build_online(
        &github_tree("p/B/*", "extract: {'p/*/**': /x/}"),
        &server.transport(),
    )
    .unwrap();
    let mode = support::mode_of(&std::fs::metadata(work.out().join("x/run.sh")).unwrap());
    assert_eq!(mode & 0o777, support::mode(0o755));
    let work = Workspace::new();
    work.build_online(
        &github_tree("p/*/1.yaml", "member: p/C/1.yaml, to: /c.yaml"),
        &server.transport(),
    )
    .unwrap();
    assert_eq!(files(&work.out())["c.yaml"], b"c1");
}

#[test]
fn a_tree_file_must_be_what_the_commit_records() {
    let server = Server::start();
    warehouse(&server);
    server.route(
        &format!("/raw/o/r/{COMMIT}/p/A/2.yaml"),
        Reply::Ok(b"tampered".to_vec()),
    );
    let error = online(
        &Workspace::new(),
        &github_tree("p/A/*", "unpack: /"),
        &server.transport(),
    );
    assert!(
        error.contains("does not match the file the commit records"),
        "{error}"
    );
}

#[test]
fn a_tree_glob_must_match_regular_files() {
    let server = Server::start();
    warehouse(&server);
    for (glob, what) in [
        ("q/*", "no file of the o/r commit"),
        ("p/*.yaml", "p/link.yaml in the o/r commit"),
        ("p/s*", "is a submodule"),
    ] {
        let error = online(
            &Workspace::new(),
            &github_tree(glob, "unpack: /"),
            &server.transport(),
        );
        assert!(error.contains(what), "{glob}: {error}");
    }
}

#[test]
fn a_tree_is_not_one_file() {
    let error = Workspace::new().fails("posix", &github_tree("p/*", "to: /a"));
    assert!(
        error.contains("a github_tree holds several files"),
        "{error}"
    );
    let error = Workspace::new().fails("posix", &github_tree("p/*", "unpack: /"));
    assert!(
        error.contains("has not been checked against its commit"),
        "{error}"
    );
}

// ---- the lock ----

fn unlocked() -> Locked {
    Locked::default()
}

fn growing(locked: &Locked) -> Lock<'_> {
    Lock {
        locked,
        frozen: false,
    }
}

fn frozen(locked: &Locked) -> Lock<'_> {
    Lock {
        locked,
        frozen: true,
    }
}

/// The lock as its file reads, to look inside it.
fn toml(locked: &Locked) -> String {
    let mut file = LockFile::default();
    file.set("recipe.yml", locked.clone());
    file.to_toml()
}

fn api_requests(server: &Server) -> usize {
    server
        .requests()
        .iter()
        .filter(|request| request.path.starts_with("/api/"))
        .count()
}

#[test]
fn a_locked_release_downloads_without_asking_github() {
    let server = Server::start();
    release(&server, &[("r-1.0.bin", Some(b"asset"))]);
    server.route(
        "/dl/o/r/releases/download/v1/r-1.0.bin",
        Reply::Ok(b"asset".to_vec()),
    );
    let package = "a: {github: {repo: o/r, tag: v1, asset: 'r-*.bin'}, to: /r.bin}";
    let none = unlocked();
    let report = Workspace::new()
        .build_locked(package, Some(&server.transport()), growing(&none))
        .unwrap();
    let text = toml(&report.lock);
    assert!(text.contains("resolved_asset = \"r-1.0.bin\""), "{text}");
    assert!(text.contains(&sha256(b"asset")), "{text}");
    let asked = api_requests(&server);
    let work = Workspace::new();
    work.build_locked(package, Some(&server.transport()), frozen(&report.lock))
        .unwrap();
    assert_eq!(files(&work.out())["r.bin"], b"asset");
    assert_eq!(api_requests(&server), asked, "the lock answers for GitHub");
    let error = Workspace::new()
        .build_locked(package, Some(&server.transport()), frozen(&none))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("is not in the lock: run parm lock"),
        "{error}"
    );
}

#[test]
fn latest_and_ranges_resolve_to_one_release() {
    let server = Server::start();
    let tags = ["v3.0.0-beta.1", "v2.1.0", "v2.0.5", "v1.9.0", "v2.2.0"];
    let listing = serde_json::json!([
        {"tag_name": "v3.0.0-beta.1", "prerelease": true},
        {"tag_name": "v2.1.0"},
        {"tag_name": "nightly"},
        {"tag_name": "v2.0.5"},
        {"tag_name": "v1.9.0"},
        {"tag_name": "v2.2.0", "draft": true},
    ]);
    server.route(
        "/api/repos/o/r/releases?per_page=100&page=1",
        Reply::Ok(serde_json::to_vec(&listing).unwrap()),
    );
    server.route(
        "/api/repos/o/r/releases/latest",
        Reply::Ok(br#"{"tag_name": "v2.1.0"}"#.to_vec()),
    );
    for tag in tags {
        let contents = format!("r-{tag}").into_bytes();
        server.route(
            &format!("/api/repos/o/r/releases/tags/{tag}"),
            Reply::Ok(
                serde_json::to_vec(&serde_json::json!({
                    "assets": [{"name": "r.bin", "digest": format!("sha256:{}", sha256(&contents))}],
                }))
                .unwrap(),
            ),
        );
        server.route(
            &format!("/dl/o/r/releases/download/{tag}/r.bin"),
            Reply::Ok(contents),
        );
    }
    for (asked, built) in [
        ("latest", "r-v2.1.0"),
        ("^2.0", "r-v2.1.0"),
        ("'<2'", "r-v1.9.0"),
        ("'>=2.0.0, <2.1.0'", "r-v2.0.5"),
        ("'>=3.0.0-beta.0'", "r-v3.0.0-beta.1"),
    ] {
        let work = Workspace::new();
        work.build_online(
            &format!("a: {{github: {{repo: o/r, tag: {asked}, asset: r.bin}}, to: /r.bin}}"),
            &server.transport(),
        )
        .unwrap();
        assert_eq!(files(&work.out())["r.bin"], built.as_bytes(), "{asked}");
    }
    let error = online(
        &Workspace::new(),
        "a: {github: {repo: o/r, tag: ^9, asset: r.bin}, to: /r.bin}",
        &server.transport(),
    );
    assert!(error.contains("no o/r release matches ^9"), "{error}");
}

#[test]
fn the_lock_pins_an_asset_github_states_no_digest_for() {
    let server = Server::start();
    release(&server, &[("r.bin", None)]);
    server.route(
        "/dl/o/r/releases/download/v1/r.bin",
        Reply::Ok(b"asset".to_vec()),
    );
    let package = "a: {github: {repo: o/r, tag: v1, asset: r.bin}, to: /r.bin}";
    let none = unlocked();
    let work = Workspace::new();
    let report = work
        .build_locked(package, Some(&server.transport()), growing(&none))
        .unwrap();
    assert!(toml(&report.lock).contains(&sha256(b"asset")));
    let notices = work.notices.0.lock().unwrap().clone();
    assert!(
        notices
            .iter()
            .any(|notice| notice.contains("GitHub states no SHA-256 for r.bin")),
        "{notices:?}"
    );
    server.route(
        "/dl/o/r/releases/download/v1/r.bin",
        Reply::Ok(b"changed".to_vec()),
    );
    let error = Workspace::new()
        .build_locked(package, Some(&server.transport()), frozen(&report.lock))
        .unwrap_err()
        .to_string();
    assert!(error.contains("does not match its SHA-256"), "{error}");
}

#[test]
fn a_lock_that_pins_another_sha256_than_the_recipe_is_stale() {
    let server = Server::start();
    release(&server, &[("r.bin", Some(b"asset"))]);
    server.route(
        "/dl/o/r/releases/download/v1/r.bin",
        Reply::Ok(b"asset".to_vec()),
    );
    let none = unlocked();
    let report = Workspace::new()
        .build_locked(
            "a: {github: {repo: o/r, tag: v1, asset: r.bin}, to: /r.bin}",
            Some(&server.transport()),
            growing(&none),
        )
        .unwrap();
    let error = Workspace::new()
        .build_locked(
            &format!(
                "a: {{github: {{repo: o/r, tag: v1, asset: r.bin}}, sha256: {}, to: /r.bin}}",
                sha256(b"other")
            ),
            Some(&server.transport()),
            frozen(&report.lock),
        )
        .unwrap_err()
        .to_string();
    assert!(error.contains("has another SHA-256 in the lock"), "{error}");
}

#[test]
fn a_locked_commit_file_downloads_without_asking_github() {
    let server = Server::start();
    repository(&server, b"[a]\n", "behind");
    server.route(
        &format!("/raw/o/r/{COMMIT}/dir/a%20b.ini"),
        Reply::Ok(b"[a]\n".to_vec()),
    );
    let package = github_file("dir/a b.ini");
    let none = unlocked();
    let report = Workspace::new()
        .build_locked(&package, Some(&server.transport()), growing(&none))
        .unwrap();
    assert!(toml(&report.lock).contains(&git_sha1(b"[a]\n")));
    let asked = api_requests(&server);
    let work = Workspace::new();
    work.build_locked(&package, Some(&server.transport()), frozen(&report.lock))
        .unwrap();
    assert_eq!(files(&work.out())["a.ini"], b"[a]\n");
    assert_eq!(api_requests(&server), asked, "the lock answers for GitHub");
    // A checked file the cache already holds gets an entry too.
    let report_again = work_with_cached_file(&server, &package);
    assert_eq!(report_again, report.lock);
}

/// Builds `package` twice in one workspace, without then with a lock to
/// fill, and gives the lock's entries.
fn work_with_cached_file(server: &Server, package: &str) -> Locked {
    let work = Workspace::new();
    work.build_online(package, &server.transport()).unwrap();
    std::fs::remove_dir_all(work.out()).unwrap();
    let none = unlocked();
    work.build_locked(package, None, growing(&none))
        .unwrap()
        .lock
}

#[test]
fn a_locked_tree_downloads_without_asking_github() {
    let server = Server::start();
    warehouse(&server);
    let package = github_tree("p/B/*", "unpack: /");
    let none = unlocked();
    let report = Workspace::new()
        .build_locked(&package, Some(&server.transport()), growing(&none))
        .unwrap();
    let text = toml(&report.lock);
    assert!(text.contains("path = \"p/B/run.sh\""), "{text}");
    assert!(text.contains("executable = true"), "{text}");
    let asked = api_requests(&server);
    let work = Workspace::new();
    work.build_locked(&package, Some(&server.transport()), frozen(&report.lock))
        .unwrap();
    let placed = snapshot(&work.out());
    assert_eq!(placed["p/B/run.sh"].1, support::mode(0o755));
    assert_eq!(api_requests(&server), asked, "the lock answers for GitHub");
    // Checked earlier, offline: the entry comes from the cache.
    let work = Workspace::new();
    work.build_online(&package, &server.transport()).unwrap();
    std::fs::remove_dir_all(work.out()).unwrap();
    let cached = work.build_locked(&package, None, growing(&none)).unwrap();
    assert_eq!(cached.lock, report.lock);
}

#[test]
fn locking_keeps_what_it_can_and_drops_what_the_recipe_left() {
    let server = Server::start();
    release(&server, &[("r.bin", Some(b"asset"))]);
    server.route(
        "/dl/o/r/releases/download/v1/r.bin",
        Reply::Ok(b"asset".to_vec()),
    );
    repository(&server, b"[a]\n", "behind");
    server.route(
        &format!("/raw/o/r/{COMMIT}/dir/a%20b.ini"),
        Reply::Ok(b"[a]\n".to_vec()),
    );
    let both = format!(
        "a: {{github: {{repo: o/r, tag: v1, asset: r.bin}}, to: /r.bin}}\n{}",
        github_file("dir/a b.ini").replacen("a:", "b:", 1)
    );
    let work = Workspace::new();
    let transport = server.transport();
    let lock = |packages: &str, locked: &Locked, refresh: &Refresh<'_>| {
        let options = Options {
            base: work.dir.path(),
            target: None,
            cache: &work.cache,
            network: Network::Online(&transport),
            observer: &work.notices,
            lock: Some(growing(locked)),
        };
        parmentier_core::lock(&work.recipe(packages), &options, refresh)
    };
    let none = unlocked();
    // A pinned source is not fetched: its file is missing, and that is fine.
    let both = format!(
        "{both}\nc: {{url: '{}', sha256: {}, to: /c}}",
        server.url("/c"),
        sha256(b"c")
    );
    let full = lock(&both, &none, &Refresh::Missing).unwrap();
    assert_eq!(none.changes(&full).len(), 2, "{:?}", none.changes(&full));
    let asked = server.requests().len();
    assert_eq!(lock(&both, &full, &Refresh::Missing).unwrap(), full);
    assert_eq!(server.requests().len(), asked, "nothing to resolve");
    let again = lock(&both, &full, &Refresh::Packages(&["a".to_owned()])).unwrap();
    assert_eq!(again, full);
    assert!(server.requests().len() > asked, "a is resolved again");
    let only_a = lock(
        "a: {github: {repo: o/r, tag: v1, asset: r.bin}, to: /r.bin}",
        &full,
        &Refresh::Missing,
    )
    .unwrap();
    let changes = full.changes(&only_a);
    assert_eq!(changes.len(), 1, "{changes:?}");
    assert!(changes[0].ends_with(": removed"), "{changes:?}");
    let error = lock(&both, &full, &Refresh::Packages(&["nope".to_owned()]))
        .unwrap_err()
        .to_string();
    assert!(error.contains("the recipe has no package nope"), "{error}");
}
