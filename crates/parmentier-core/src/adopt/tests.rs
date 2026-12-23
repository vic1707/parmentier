// SPDX-License-Identifier: 0BSD
use std::{collections::BTreeMap, io::Read as _};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use lzma_rust2::XzReader;
use serde::Deserialize;

use super::{Adopted, Kept, name_for, package};
use crate::recipe::{Name, source::Newline};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    inline: Option<String>,
    #[serde(default)]
    newline: Newline,
    inline_xz: Option<String>,
    path: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Package {
    files: BTreeMap<String, Entry>,
}

/// The package `adopt` writes for one inline file, read back: its form and
/// its bytes.
fn round_trip(bytes: &[u8]) -> (&'static str, Vec<u8>) {
    let name = Name::try_from("a".to_owned()).unwrap();
    let files = [Adopted {
        to: "/a.txt",
        source: Kept::Inline(bytes),
    }];
    let yaml = package(&name, &files).unwrap();
    let read: BTreeMap<String, Package> = crate::yaml::parse(&yaml).unwrap();
    let entry = &read["a"].files["/a.txt"];
    match (&entry.inline, &entry.inline_xz) {
        (Some(text), None) => ("inline", entry.newline.apply(text)),
        (None, Some(base64)) => {
            let compact: String = base64.split_ascii_whitespace().collect();
            let compressed = STANDARD.decode(compact).unwrap();
            let mut bytes = Vec::new();
            XzReader::new(&compressed[..], true)
                .read_to_end(&mut bytes)
                .unwrap();
            ("inline_xz", bytes)
        }
        _ => panic!("{yaml}"),
    }
}

#[test]
fn text_reads_back_inline_whatever_its_newlines() {
    for text in [
        "",
        "a",
        "a\n",
        "a\n\n",
        "\n\na\n",
        "[config]\r\nthemebg=2d2d2d\r\n",
        "no end\r\nhere",
        "  indented first\nthen not\n",
        "\n  indented after a blank\n",
        "tab\tinside\n\tand first\n",
        "trailing spaces   \n   \n",
        "# a comment? no, text\n- a: [b]\n",
        "unicode: é ✓\n",
        "a line\u{2028}separator",
    ] {
        let (form, bytes) = round_trip(text.as_bytes());
        assert_eq!(form, "inline", "{text:?}");
        assert_eq!(bytes, text.as_bytes(), "{text:?}");
    }
}

#[test]
fn other_files_read_back_as_xz() {
    let binary: Vec<u8> = (0..=255).cycle().take(3000).collect();
    for bytes in [
        &b"mixed\r\nline\nends\n"[..],
        b"a lone\rreturn",
        b"\xff\xfe not UTF-8",
        b"a control \x01 character\n",
        // YAML reads an empty block as no text at all.
        b"\n",
        &binary,
    ] {
        assert_eq!(
            round_trip(bytes),
            ("inline_xz", bytes.to_vec()),
            "{bytes:?}"
        );
    }
}

#[test]
fn keys_and_paths_are_quoted_as_needed() {
    let name = Name::try_from("odd".to_owned()).unwrap();
    let paths = ["/a: b.txt", "/#x", "/[y]", "/'q\".txt", "/space at end "];
    let files: Vec<Adopted> = paths
        .iter()
        .map(|path| Adopted {
            to: path,
            source: Kept::Path(path.trim_start_matches('/')),
        })
        .collect();
    let yaml = package(&name, &files).unwrap();
    let read: BTreeMap<String, Package> = crate::yaml::parse(&yaml).unwrap();
    for path in paths {
        let entry = &read["odd"].files[path];
        assert_eq!(entry.path.as_deref(), Some(path.trim_start_matches('/')));
    }
}

#[test]
fn names_come_from_the_file_s() {
    let name = |path| name_for(path).map(|name| name.to_string());
    assert_eq!(name("/bootloader/nyx.ini").as_deref(), Some("nyx-ini"));
    assert_eq!(name("/._Mac File.TXT").as_deref(), Some("mac-file-txt"));
    assert_eq!(name("/a/").as_deref(), Some("a"));
    assert_eq!(name("/.."), None);
}
