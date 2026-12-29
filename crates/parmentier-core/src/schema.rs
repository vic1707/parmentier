// SPDX-License-Identifier: 0BSD
//! The JSON Schema of a recipe, for editors.
use schemars::generate::SchemaSettings;

use crate::{generator::Generators, recipe::Recipe};

/// The recipe's JSON Schema, pretty-printed, ending with a newline.
///
/// The schema states every rule it can. Two need the network and are checked
/// when building: whether a `github` asset needs `sha256`, and whether an
/// asset glob matches exactly one asset.
pub fn json_schema() -> String {
    json_schema_with::<()>()
}

/// The schema of a recipe read with the Generators `G`, whose keys it adds
/// to targets.
pub fn json_schema_with<G: Generators>() -> String {
    let generator = SchemaSettings::draft2020_12().into_generator();
    let schema = generator.into_root_schema_for::<Recipe<G>>();
    let mut text = serde_json::to_string_pretty(&schema).unwrap_or_default();
    text.push('\n');
    text
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::json_schema;
    use crate::Recipe;

    const SHA: &str = "08f1a17a588caabd06cddb7d6342284589ddba253e23745ab03a27c3e2ec4685";
    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn the_committed_schema_is_current() {
        let committed = include_str!("../../../schema/parmentier.schema.json");
        assert!(
            committed == json_schema(),
            "schema/parmentier.schema.json is stale: run `mise run schema`"
        );
    }

    fn recipe(packages: &str) -> String {
        format!(
            "parmentier: 1\ntargets:\n  sd:\n    profile: fat32\n    packages:\n      {}\n",
            packages.replace('\n', "\n      ")
        )
    }

    /// Recipes the parser and the schema must both accept.
    fn accepted() -> Vec<String> {
        [
            format!("a: {{url: 'https://example.org/a.zip', sha256: {SHA}, unpack: /}}"),
            "a: {path: a.zip, extract: {'*/x/**': /x/, '*.bin': /p/}}".to_owned(),
            "a: {path: a.zip, folder: {from: '*/apps/x', to: /apps/x/}}".to_owned(),
            "a: {inline_b64: aGk=, to: /a.txt}".to_owned(),
            "a: {inline_xz: aGk=, member: inner/a.bin, to: /a.bin}".to_owned(),
            "a: {inline: 'x', newline: crlf, to: /a.ini}".to_owned(),
            "a: {github: {repo: o/r, tag: v1.0, asset: 'r-*.zip'}, unpack: /, collisions: error}"
                .to_owned(),
            "a: {github: {repo: o/r, tag: latest, asset: a.zip}, unpack: /}".to_owned(),
            "a: {github: {repo: o/r, tag: '>=2, <3', asset: a.zip}, unpack: /}".to_owned(),
            "a: {github: {repo: o/r, tag: ^1.12, asset: a.zip}, unpack: /}".to_owned(),
            format!(
                "a: {{github_file: {{repo: o/r, commit: {COMMIT}, path: a/b.ini, branch: main}}, to: /b.ini}}"
            ),
            "a:\n  files:\n    /x.ini: {inline: '[a]'}\n    /y.bin: {path: y.zip, member: y.bin}".to_owned(),
            format!("a: {{google_drive: 1IAOjlMG0AE7Gq8tiint5nRJvBG5FHPCP, sha256: {SHA}, folder: {{from: 'x*', to: /}}}}"),
            format!("a: {{github_tree: {{repo: o/r, commit: {COMMIT}, path: 'a/{{x,y}}/*.yaml'}}, unpack: /}}"),
            format!("a: {{github_tree: {{repo: o/r, commit: {COMMIT}, path: 'a/**'}}, member: a/b.ini, to: /b.ini}}"),
            "a: {post: 'log.info(1)'}".to_owned(),
            "a: {inline: hi, to: /a, x-version: 1.1.1, x-note: {by: hand}}".to_owned(),
            "a: {x-note: b, post: x}".to_owned(),
            "a: {inline: hi, to: /a, x-version: 2.1}".to_owned(),
            "a: {path: a.zip, unpack: /, transform: {path: t.luau}, check: x}".to_owned(),
            format!("a: {{url: 'http://example.org/a', sha256: {SHA}, to: /a}}"),
        ]
        .map(|packages| recipe(&packages))
        .into_iter()
        .chain(["parmentier: 1\nx-note: hi\nx-firmware: {version: 19.0.1}\ntargets:\n  sd:\n    profile: posix\n    packages:\n      p: {inline: hi, to: /a}\n".to_owned(), "parmentier: 1\ntargets: {sd: {profile: posix, x-note: hi, packages: {a: {inline: hi, to: /a}}}}".to_owned(), "parmentier: 1\nlimits: {archive_member: 1 GiB, hook_ticks: 5}\ntargets:\n  a-b_c+d:\n    profile: posix\n    collisions: keep_first\n    packages:\n      p: {inline_b64: aGk=, to: /a}\n".to_owned(),
            "parmentier: 1\ntargets: {sd: {profile: fat32, packages: {a: {inline: a, to: /a}}, parts: {mk8: {packages: {b: {inline: b, to: /b}}, x-note: hi}}}}".to_owned(),
            "parmentier: 1\ntargets: {sd: {profile: fat32, parts: {mk8: {packages: {b: {inline: b, to: /b}}}}}}".to_owned(),
            "parmentier: 1\ntargets: {sd: {profile: fat32, ignore: [/Nintendo, '/**/._*'], packages: {a: {inline: a, to: /a}}}}".to_owned()])
        .collect()
    }

    /// Recipes the parser and the schema must both refuse, with the rule each breaks.
    fn refused() -> Vec<(&'static str, String)> {
        let packages = [
            (
                "url without sha256",
                "a: {url: 'https://example.org/a', to: /a}".to_owned(),
            ),
            (
                "ftp url",
                format!("a: {{url: 'ftp://example.org/a', sha256: {SHA}, to: /a}}"),
            ),
            (
                "two sources",
                "a: {path: a, inline_b64: aGk=, to: /a}".to_owned(),
            ),
            ("no placement", "a: {path: a.zip}".to_owned()),
            (
                "two placements",
                "a: {path: a.zip, to: /a, unpack: /}".to_owned(),
            ),
            (
                "placement without source",
                "a: {to: /a, post: x}".to_owned(),
            ),
            (
                "inline text with member",
                "a: {inline: x, member: y, to: /a}".to_owned(),
            ),
            (
                "inline text unpacked",
                "a: {inline: x, unpack: /}".to_owned(),
            ),
            (
                "member unpacked",
                "a: {path: a.zip, member: x, unpack: /}".to_owned(),
            ),
            (
                "newline without inline text",
                "a: {path: a, newline: crlf, to: /a}".to_owned(),
            ),
            ("root as a file", "a: {path: a, to: /}".to_owned()),
            ("folder as a file", "a: {path: a, to: /a/}".to_owned()),
            ("dot-dot path", "a: {path: a, to: /a/../b}".to_owned()),
            ("unknown key", "a: {path: a, to: /a, unpakc: /}".to_owned()),
            (
                "sha256 without source",
                format!("a: {{sha256: {SHA}, post: x}}"),
            ),
            ("empty package", "a: {collisions: error}".to_owned()),
            (
                "tag with a space",
                "a: {github: {repo: o/r, tag: v1 beta, asset: a.zip}, unpack: /}".to_owned(),
            ),
            (
                "bad repo",
                "a: {github: {repo: o, tag: v1, asset: a.zip}, unpack: /}".to_owned(),
            ),
            (
                "short commit",
                "a: {github_file: {repo: o/r, commit: abc123, path: a}, to: /a}".to_owned(),
            ),
            ("bad sha256", "a: {path: a, sha256: abc, to: /a}".to_owned()),
            (
                "tree with a sha256",
                format!(
                    "a: {{github_tree: {{repo: o/r, commit: {COMMIT}, path: 'a/*'}}, sha256: {SHA}, unpack: /}}"
                ),
            ),
            (
                "tree in files",
                format!(
                    "a: {{files: {{/a: {{github_tree: {{repo: o/r, commit: {COMMIT}, path: a}}}}}}}}"
                ),
            ),
            (
                "tree from the root",
                format!(
                    "a: {{github_tree: {{repo: o/r, commit: {COMMIT}, path: '/a/*'}}, unpack: /}}"
                ),
            ),
            (
                "drive without sha256",
                "a: {google_drive: 1IAOjlMG0AE7Gq8tiint5nRJvBG5FHPCP, unpack: /}".to_owned(),
            ),
            (
                "drive link",
                format!(
                    "a: {{google_drive: 'https://drive.google.com/file/d/x', sha256: {SHA}, unpack: /}}"
                ),
            ),
            (
                "extract from /",
                "a: {path: a.zip, extract: {'/x/**': /x/}}".to_owned(),
            ),
            ("empty extract", "a: {path: a.zip, extract: {}}".to_owned()),
            ("empty files", "a: {files: {}}".to_owned()),
            (
                "file without source",
                "a: {files: {/a: {sha256: x}}}".to_owned(),
            ),
            ("bad name", "A: {path: a, to: /a}".to_owned()),
            ("hook with url", "a: {post: {url: x}}".to_owned()),
            (
                "bad collisions",
                "a: {path: a, to: /a, collisions: maybe}".to_owned(),
            ),
            ("empty path", "a: {path: '', to: /a}".to_owned()),
            ("empty hook", "a: {post: ''}".to_owned()),
            ("empty hook path", "a: {post: {path: ''}}".to_owned()),
            (
                "absolute member",
                "a: {path: a.zip, member: /x, to: /a}".to_owned(),
            ),
            (
                "dot-dot member",
                "a: {path: a.zip, member: a/../x, to: /a}".to_owned(),
            ),
            (
                "folder member",
                "a: {path: a.zip, member: a/, to: /a}".to_owned(),
            ),
            (
                "backslash member",
                "a: {path: a.zip, member: 'a\\b', to: /a}".to_owned(),
            ),
            (
                "drive member",
                "a: {path: a.zip, member: 'C:/x', to: /a}".to_owned(),
            ),
            (
                "sha256 on inline text",
                format!("a: {{inline: x, sha256: {SHA}, to: /a}}"),
            ),
            (
                "sha256 on inline bytes",
                format!("a: {{inline_b64: aGk=, sha256: {SHA}, to: /a}}"),
            ),
            (
                "member with unpack",
                "a: {url: x, member: y, unpack: /}".to_owned(),
            ),
            (
                "placement in files",
                "a: {files: {/a: {path: a, to: /b}}}".to_owned(),
            ),
            (
                "unknown key in files",
                "a: {files: {/a: {path: a, x-note: b}}}".to_owned(),
            ),
            (
                "a version that is a mapping",
                "a: {inline: hi, to: /a, x-version: {by: hand}}".to_owned(),
            ),
            (
                "unknown key with no source",
                "a: {post: x, unpakc: /}".to_owned(),
            ),
            (
                "two sources in files",
                "a: {files: {/a: {path: a, url: b}}}".to_owned(),
            ),
        ];
        let mut refused: Vec<(&'static str, String)> = packages
            .into_iter()
            .map(|(rule, packages)| (rule, recipe(&packages)))
            .collect();
        refused.extend([
            ("format 2", "parmentier: 2\ntargets: {sd: {profile: posix, packages: {a: {inline_b64: aGk=, to: /a}}}}".to_owned()),
            ("no profile", "parmentier: 1\ntargets: {sd: {packages: {a: {inline_b64: aGk=, to: /a}}}}".to_owned()),
            ("no targets", "parmentier: 1\ntargets: {}".to_owned()),
            ("no packages", "parmentier: 1\ntargets: {sd: {profile: posix, packages: {}}}".to_owned()),
            ("null packages", "parmentier: 1\ntargets: {sd: {profile: posix, packages: null}}".to_owned()),
            ("a target without packages", "parmentier: 1\ntargets: {sd: {profile: posix}}".to_owned()),
            ("unknown profile", "parmentier: 1\ntargets: {sd: {profile: ntfs, packages: {a: {inline_b64: aGk=, to: /a}}}}".to_owned()),
            ("bad limit", "parmentier: 1\nlimits: {archive_member: 8 GB}\ntargets: {sd: {profile: posix, packages: {a: {inline_b64: aGk=, to: /a}}}}".to_owned()),
            ("zero limit", "parmentier: 1\nlimits: {archive_member: 0}\ntargets: {sd: {profile: posix, packages: {a: {inline_b64: aGk=, to: /a}}}}".to_owned()),
            ("unknown recipe key", "parmentier: 1\ntarget: {}\ntargets: {sd: {profile: posix, packages: {a: {inline: hi, to: /a}}}}".to_owned()),
            ("unknown target key", "parmentier: 1\ntargets: {sd: {profile: posix, colisions: error, packages: {a: {inline: hi, to: /a}}}}".to_owned()),
            ("no parts", "parmentier: 1\ntargets: {sd: {profile: posix, parts: {}}}".to_owned()),
            ("an ignore glob from no root", "parmentier: 1\ntargets: {sd: {profile: posix, ignore: [Nintendo], packages: {a: {inline: hi, to: /a}}}}".to_owned()),
            ("a part with ignore", "parmentier: 1\ntargets: {sd: {profile: posix, parts: {mk8: {ignore: [/x], packages: {a: {inline: hi, to: /a}}}}}}".to_owned()),
            ("a part without packages", "parmentier: 1\ntargets: {sd: {profile: posix, parts: {mk8: {x-note: hi}}}}".to_owned()),
            ("a part with a profile", "parmentier: 1\ntargets: {sd: {profile: posix, parts: {mk8: {profile: posix, packages: {a: {inline: hi, to: /a}}}}}}".to_owned()),
            ("a part with collisions", "parmentier: 1\ntargets: {sd: {profile: posix, parts: {mk8: {collisions: error, packages: {a: {inline: hi, to: /a}}}}}}".to_owned()),
            ("a part with parts", "parmentier: 1\ntargets: {sd: {profile: posix, parts: {mk8: {packages: {a: {inline: hi, to: /a}}, parts: {b: {packages: {b: {inline: hi, to: /b}}}}}}}}".to_owned()),
            ("a part's bad name", "parmentier: 1\ntargets: {sd: {profile: posix, parts: {MK8: {packages: {a: {inline: hi, to: /a}}}}}}".to_owned()),
            ("a part's package that does nothing", "parmentier: 1\ntargets: {sd: {profile: posix, parts: {mk8: {packages: {a: {}}}}}}".to_owned()),
            ("zero limit with a unit", "parmentier: 1\nlimits: {archive_total: 0 GiB}\ntargets: {sd: {profile: posix, packages: {a: {inline_b64: aGk=, to: /a}}}}".to_owned()),
        ]);
        refused
    }

    fn validator() -> jsonschema::Validator {
        let schema: Value = serde_json::from_str(&json_schema()).unwrap();
        jsonschema::validator_for(&schema).unwrap()
    }

    fn as_json(yaml: &str) -> Value {
        serde_saphyr::from_str(yaml).unwrap()
    }

    #[test]
    fn the_schema_and_the_parser_agree() {
        let validator = validator();
        for yaml in accepted() {
            if let Err(error) = Recipe::parse(&yaml) {
                panic!("the parser refuses\n{yaml}\n{error}");
            }
            let errors: Vec<String> = validator
                .iter_errors(&as_json(&yaml))
                .map(|error| format!("{} at {}", error, error.instance_path()))
                .collect();
            assert!(errors.is_empty(), "the schema refuses\n{yaml}\n{errors:#?}");
        }
        for (rule, yaml) in refused() {
            assert!(
                Recipe::parse(&yaml).is_err(),
                "the parser accepts {rule}:\n{yaml}"
            );
            assert!(
                !validator.is_valid(&as_json(&yaml)),
                "the schema accepts {rule}:\n{yaml}"
            );
        }
    }
}
