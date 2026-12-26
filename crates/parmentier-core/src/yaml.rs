// SPDX-License-Identifier: 0BSD
//! How recipes are read: YAML with a budget, and no tricks.
use std::fmt;

use serde::de::{self, Deserialize, DeserializeOwned, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_saphyr::{MergeKeyPolicy, Spanned};

use crate::error::{ErrorKind, Location, Result};

const MAX_DEPTH: usize = 24;

pub(crate) fn options() -> serde_saphyr::Options {
    serde_saphyr::options! {
        merge_keys: MergeKeyPolicy::Error,
        reject_unsupported_tags: true,
        strict_booleans: true,
        no_schema: true,
        // A !!binary scalar is read as its base64 text: an x- key may hold any
        // bytes, as sops prints them, and inline_xz takes base64 as is.
        ignore_binary_tag_for_string: true,
        with_snippet: false,
        budget: serde_saphyr::budget! {
            max_events: 200_000,
            max_aliases: 256,
            max_anchors: 256,
            max_depth: MAX_DEPTH,
            max_documents: 1,
            max_nodes: 65_536,
            max_reader_input_bytes: None,
            max_total_scalar_bytes: usize::MAX,
            flow_nesting_limit: MAX_DEPTH,
        },
    }
}

/// Reads `text` as a `T`. A YAML error names its line.
pub(crate) fn parse<T: DeserializeOwned>(text: &str) -> Result<T> {
    serde_saphyr::from_str_with_options(text, options()).map_err(|error| {
        let at = error
            .location()
            .map(|at| entry_at(text, at.line(), at.column()))
            .unwrap_or_default();
        crate::Error::from(ErrorKind::Yaml(message(&error))).at(&at)
    })
}

/// Where an error at `line` and `column` is shown. serde reads flattened keys,
/// such as a package's source, from a copy that keeps no position: an error
/// there points at the start of the mapping holding them. The entry whose
/// value starts there is shown instead, at its key, named as plan errors name
/// it: `sd › mk8 › ctgp-dx`. Any other error keeps its place.
fn entry_at(text: &str, line: u64, column: u64) -> Location {
    let at = Location::line(line, column);
    // The YAML read once already, so this second reading succeeds.
    let Ok(root) = serde_saphyr::from_str_with_options::<Node>(text, options()) else {
        return at;
    };
    let mut path = Vec::new();
    match root.entry_at(line, column, &mut path) {
        Some(key) => named(&path).at_line(key.0, key.1),
        None => at,
    }
}

/// The place a path of keys from the recipe's root names: its target, part,
/// Generator key, package and `files` entry, as far as it goes.
fn named(path: &[String]) -> Location {
    let mut at = Location::default();
    let mut keys = path.iter().map(String::as_str);
    if keys.next() != Some("targets") {
        return at;
    }
    let Some(target) = keys.next() else {
        return at;
    };
    at = at.target(target);
    let mut keys = keys.peekable();
    if keys.next_if_eq(&"parts").is_some() {
        match keys.next() {
            Some(part) => at = at.part(part),
            None => return at,
        }
    }
    let Some(holder) = keys.next() else {
        return at;
    };
    if holder != "packages" {
        at = at.key(holder);
    }
    let Some(package) = keys.next() else {
        return at;
    };
    at = at.package(package);
    if let (Some("files"), Some(file)) = (keys.next(), keys.next()) {
        at = at.file(file);
    }
    at
}

/// A YAML document with the place of every key and value, read straight from
/// the text, where `Spanned` keeps its place.
enum Node {
    Mapping(Vec<(Spanned<Key>, Spanned<Node>)>),
    Sequence(Vec<Spanned<Node>>),
    Scalar,
}

/// A mapping key as text, whatever scalar it is.
struct Key(String);

impl Node {
    /// The key of the deepest entry whose value is a mapping starting at
    /// `line` and `column`, with the keys leading to it in `path`.
    fn entry_at(&self, line: u64, column: u64, path: &mut Vec<String>) -> Option<(u64, u64)> {
        // Only a mapping: an error in a scalar already names its exact place.
        let starts = |node: &Spanned<Node>| {
            matches!(node.value, Self::Mapping(_))
                && [node.defined, node.referenced]
                    .iter()
                    .any(|at| (at.line(), at.column()) == (line, column))
        };
        match self {
            Self::Mapping(entries) => entries.iter().find_map(|(key, value)| {
                path.push(key.value.0.clone());
                let found = value.value.entry_at(line, column, path).or_else(|| {
                    starts(value).then(|| (key.referenced.line(), key.referenced.column()))
                });
                if found.is_none() {
                    path.pop();
                }
                found
            }),
            Self::Sequence(items) => items.iter().enumerate().find_map(|(index, item)| {
                path.push(index.to_string());
                let found = item.value.entry_at(line, column, path);
                if found.is_none() {
                    path.pop();
                }
                found
            }),
            Self::Scalar => None,
        }
    }
}

impl<'de> Deserialize<'de> for Node {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        deserializer.deserialize_any(NodeVisitor)
    }
}

struct NodeVisitor;

/// Visits each scalar as a [`Node::Scalar`].
macro_rules! scalars {
    ($($visit:ident($type:ty)),* $(,)?) => {$(
        fn $visit<E: de::Error>(self, _: $type) -> std::result::Result<Node, E> {
            Ok(Node::Scalar)
        }
    )*};
}

impl<'de> Visitor<'de> for NodeVisitor {
    type Value = Node;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("any YAML")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Node, A::Error> {
        let mut entries = Vec::new();
        while let Some(entry) = map.next_entry()? {
            entries.push(entry);
        }
        Ok(Node::Mapping(entries))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Node, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element()? {
            items.push(item);
        }
        Ok(Node::Sequence(items))
    }

    scalars! {
        visit_bool(bool), visit_i64(i64), visit_u64(u64), visit_f64(f64),
        visit_str(&str), visit_bytes(&[u8]),
    }

    fn visit_unit<E: de::Error>(self) -> std::result::Result<Node, E> {
        Ok(Node::Scalar)
    }

    fn visit_none<E: de::Error>(self) -> std::result::Result<Node, E> {
        Ok(Node::Scalar)
    }
}

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        deserializer.deserialize_any(KeyVisitor)
    }
}

struct KeyVisitor;

/// Visits each scalar as its text.
macro_rules! texts {
    ($($visit:ident($type:ty)),* $(,)?) => {$(
        fn $visit<E: de::Error>(self, value: $type) -> std::result::Result<Key, E> {
            Ok(Key(value.to_string()))
        }
    )*};
}

impl Visitor<'_> for KeyVisitor {
    type Value = Key;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("a scalar key")
    }

    texts! { visit_bool(bool), visit_i64(i64), visit_u64(u64), visit_f64(f64), visit_str(&str) }

    fn visit_unit<E: de::Error>(self) -> std::result::Result<Key, E> {
        Ok(Key(String::new()))
    }

    fn visit_none<E: de::Error>(self) -> std::result::Result<Key, E> {
        Ok(Key(String::new()))
    }
}

/// The error's message, without the location parmentier prints itself.
fn message(error: &serde_saphyr::Error) -> String {
    let mut text = error.to_string();
    // serde-saphyr appends " at line L, column C"; the location is shown first instead.
    if let Some(end) = text.rfind(" at line ") {
        text.truncate(end);
    }
    match text.strip_prefix("duplicate mapping key: ") {
        Some(rest) => {
            let key = rest
                .split(", set DuplicateKeyPolicy")
                .next()
                .unwrap_or(rest);
            format!("{key} is listed twice")
        }
        None => text,
    }
}
