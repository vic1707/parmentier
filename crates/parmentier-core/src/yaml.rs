// SPDX-License-Identifier: 0BSD
//! How recipes are read: YAML with a budget, and no tricks.
use serde::de::DeserializeOwned;
use serde_saphyr::MergeKeyPolicy;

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
            .map(|at| Location::line(at.line(), at.column()))
            .unwrap_or_default();
        crate::Error::from(ErrorKind::Yaml(message(&error))).at(&at)
    })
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
