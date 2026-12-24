// SPDX-License-Identifier: 0BSD
//! Hooks in a build: what they change, what they may not, and their errors.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use support::{Workspace, files, zip};

fn file(out: &std::path::Path, name: &str) -> String {
    String::from_utf8(files(out)[name].clone()).unwrap()
}

#[test]
fn post_hooks_edit_the_tree() {
    let work = Workspace::new();
    work.build(
        "posix",
        "\
a:
  inline: |
    [config]
    autoboot=0
  to: /boot.ini
  post: |
    local boot = ini.decode(tree:read('/boot.ini'))
    boot.config.autoboot = 1
    tree:write('boot.ini', ini.encode(boot))
    tree:write('/made/by/a.txt', 'a')
    tree:copy('/made/by/a.txt', '/copy.txt')
    tree:mode('/copy.txt', 493)
    log.info('size', tree:size('/copy.txt'), tree:owner('/copy.txt'))
    print(table.concat(tree:glob('/**/*.txt'), ','))
    assert(tree:exists('/made/by') and not tree:exists('/nothing'))
b:
  inline: b
  to: /b/old.txt
  post: |
    tree:rename('/b', '/c')
    tree:remove('/made')
",
    )
    .unwrap();
    let out = work.out();
    let found = files(&out);
    let names: Vec<&str> = found.keys().map(String::as_str).collect();
    assert_eq!(names, ["boot.ini", "c/old.txt", "copy.txt"]);
    assert_eq!(file(&out, "boot.ini"), "[config]\nautoboot=1\n");
    assert_eq!(support::snapshot(&out)["copy.txt"].1, support::mode(0o755));
    let notices = work.notices.0.lock().unwrap().clone();
    assert_eq!(
        notices,
        [
            "info: t › a: size\t1\ta",
            "info: t › a: /b/old.txt,/copy.txt,/made/by/a.txt"
        ]
    );
}

#[test]
fn writing_another_package_s_file_follows_the_policy() {
    let work = Workspace::new();
    let packages = "\
a: {inline: a, to: /x}
b: {post: \"tree:write('/x', 'b')\", collisions: error}
";
    let error = work.fails("posix", packages);
    assert!(
        error.starts_with("t › b (line 8): post hook, line 1: a and b both place /x"),
        "{error}"
    );
    let work = Workspace::new();
    work.build("posix", &packages.replace("error", "overwrite"))
        .unwrap();
    assert_eq!(file(&work.out(), "x"), "b");
    assert_eq!(*work.notices.0.lock().unwrap(), ["t: b replaces a's /x"]);
}

#[test]
fn check_hooks_read_and_may_stop_the_build() {
    let work = Workspace::new();
    let error = work.fails(
        "posix",
        "a: {inline: a, to: /x, check: \"if tree:read('/x') == 'a' then error('x holds a', 0) end\"}",
    );
    assert_eq!(error, "t › a (line 7): check hook: x holds a");
    let error = work.fails(
        "posix",
        "a: {inline: a, to: /x, check: \"tree:write('/y', 'y')\"}",
    );
    assert!(
        error.ends_with(
            "check hook, line 1: a check hook cannot change the tree: change it in a post hook"
        ),
        "{error}"
    );
    for call in [
        "tree:remove('/x')",
        "tree:mode('/x', 420)",
        "tree:rename('/x', '/y')",
    ] {
        let error = work.fails(
            "posix",
            &format!("a: {{inline: a, to: /x, check: \"{call}\"}}"),
        );
        assert!(error.contains("cannot change the tree"), "{call}: {error}");
    }
}

#[test]
fn hooks_reach_the_tree_only() {
    let work = Workspace::new();
    work.file("secret", b"secret");
    for (path, reason) in [
        ("'../secret'", "has an empty, . or .. name"),
        ("'/etc/passwd'", "/etc/passwd is not in the tree"),
        ("'a' .. string.char(92) .. 'b'", "holds a \\"),
    ] {
        let error = work.fails(
            "posix",
            &format!("a: {{inline: a, to: /x, post: \"tree:read({path})\"}}"),
        );
        assert!(error.contains(reason), "{path}: {error}");
    }
}

#[test]
fn each_hook_gets_its_own_globals() {
    let work = Workspace::new();
    work.build(
        "posix",
        "\
a: {inline: a, to: /x, post: 'shared = 1'}
b: {post: 'assert(shared == nil, \"a global leaked\")'}
",
    )
    .unwrap();
}

#[test]
fn limits_stop_hooks() {
    let work = Workspace::new();
    let error = work
        .build_limited(
            "limits: {hook_ticks: 1000}",
            "a: {post: 'while true do end'}",
        )
        .unwrap_err()
        .to_string();
    assert_eq!(
        error,
        "t › a (line 7): post hook ran too long: it may loop forever"
    );
    let error = work
        .build_limited(
            "limits: {hook_memory: 4 MiB}",
            "a: {post: 'local s = string.rep(\"x\", 2^24)'}",
        )
        .unwrap_err()
        .to_string();
    assert_eq!(error, "t › a (line 7): post hook used more than 4 MiB");
}

#[test]
fn transforms_change_bytes_or_choose_members() {
    let work = Workspace::new();
    work.file(
        "a.zip",
        &zip(&[
            ("dir/", b""),
            ("dir/keep.txt", b"keep"),
            ("dir/drop.bin", b"drop"),
            ("empty/", b""),
        ]),
    );
    work.file("upper.luau", b"return (...):upper()");
    work.build(
        "posix",
        "\
text: {inline: hello, to: /hello, transform: {path: upper.luau}}
member: {path: a.zip, member: dir/keep.txt, to: /member, transform: 'return (...) .. \"!\"'}
archive:
  path: a.zip
  unpack: /a/
  transform: |
    local keep = {}
    for _, name in ipairs(...) do
      if not name:match('%.bin$') and name ~= 'empty/' then table.insert(keep, name) end
    end
    return keep
",
    )
    .unwrap();
    let snapshot = support::snapshot(&work.out());
    let paths: Vec<&str> = snapshot.keys().map(String::as_str).collect();
    assert_eq!(paths, ["a", "a/dir", "a/dir/keep.txt", "hello", "member"]);
    assert_eq!(file(&work.out(), "hello"), "HELLO");
    assert_eq!(file(&work.out(), "member"), "keep!");
}

#[test]
fn transform_errors_name_the_hook() {
    let work = Workspace::new();
    work.file("a.zip", &zip(&[("a", b"a")]));
    let error = work.fails("posix", "a: {inline: x, to: /x, transform: 'return 1'}");
    assert_eq!(
        error,
        "t › a (line 7): transform hook: a transform returns the file's new bytes as a string, not a integer"
    );
    let error = work.fails(
        "posix",
        "a: {path: a.zip, unpack: /, transform: 'return {\"b\"}'}",
    );
    assert!(
        error.ends_with("transform hook keeps \"b\", which the archive does not hold"),
        "{error}"
    );
}

#[test]
fn hooks_are_deterministic() {
    let packages = "\
a:
  inline: x
  to: /x
  transform: 'return tostring(math.random(1e9))'
  post: \"tree:write('/y', tostring(math.random(1e9)))\"
";
    let first = Workspace::new();
    first.build("posix", packages).unwrap();
    let second = Workspace::new();
    second.build("posix", packages).unwrap();
    assert_eq!(files(&first.out()), files(&second.out()));
}
