// SPDX-License-Identifier: 0BSD
//! Hooks as the recipe writes them: Luau text, or a local file.
use nnn::nnn;
use schemars::JsonSchema;
use serde::Deserialize;

use super::source::LocalPath;

/// A Luau script: its text, or {path: FILE} for a file beside the recipe.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(untagged, expecting = "a hook: Luau text, or {path: FILE}")]
pub enum Hook {
    /// The script, written in the recipe.
    Text(Script),
    /// A local file holding the script, relative to the recipe.
    File(HookFile),
}

/// A local file holding a hook's script.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HookFile {
    /// Relative to the recipe's folder.
    pub path: LocalPath,
}

/// A hook's Luau text.
#[nnn(
    derive(Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema),
    nnn_derive(TryFrom, Deref),
    validators(not_empty => "a hook cannot be empty"),
    attrs(schemars(extend("minLength" = 1))),
)]
pub struct Script(String);
