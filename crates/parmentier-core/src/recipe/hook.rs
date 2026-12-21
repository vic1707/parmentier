// SPDX-License-Identifier: 0BSD
//! Hooks as the recipe writes them: Luau text, or a local file.
use std::{borrow::Cow, fmt, path::PathBuf};

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{
    Deserialize, Deserializer,
    de::{self, MapAccess, Visitor},
};

/// A Luau script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hook {
    /// The script, written in the recipe.
    Text(String),
    /// A local file holding the script, relative to the recipe.
    Path(PathBuf),
}

impl<'de> Deserialize<'de> for Hook {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(HookVisitor)
    }
}

struct HookVisitor;

impl<'de> Visitor<'de> for HookVisitor {
    type Value = Hook;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("Luau text, or {path: FILE}")
    }

    fn visit_str<E: de::Error>(self, text: &str) -> Result<Hook, E> {
        if text.is_empty() {
            return Err(E::custom("a hook cannot be empty"));
        }
        Ok(Hook::Text(text.to_owned()))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Hook, A::Error> {
        let mut path = None;
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "path" if path.is_none() => {
                    let value = map.next_value::<PathBuf>()?;
                    if value.as_os_str().is_empty() {
                        return Err(de::Error::custom("a hook's path cannot be empty"));
                    }
                    path = Some(value);
                }
                "path" => return Err(de::Error::duplicate_field("path")),
                other => return Err(de::Error::unknown_field(other, &["path"])),
            }
        }
        path.map(Hook::Path)
            .ok_or_else(|| de::Error::missing_field("path"))
    }
}

impl JsonSchema for Hook {
    fn schema_name() -> Cow<'static, str> {
        "Hook".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "A Luau script: its text, or {path: FILE} for a file beside the recipe.",
            "oneOf": [
                {"type": "string", "minLength": 1},
                {
                    "type": "object",
                    "properties": {"path": {"type": "string", "minLength": 1}},
                    "required": ["path"],
                    "additionalProperties": false
                }
            ]
        })
    }
}
