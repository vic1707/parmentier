// SPDX-License-Identifier: 0BSD
//! The recipe, as read from YAML. Reading is pure: it opens no file and no
//! connection.
pub mod hook;
pub mod op;
pub mod package;
pub mod path;
pub mod source;
#[cfg(test)]
mod tests;

use std::{borrow::Cow, collections::BTreeSet, fmt, marker::PhantomData};

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, DeserializeOwned, MapAccess, Visitor},
};
use serde_saphyr::Spanned;

use self::package::{Package, RawPackage};
use crate::{
    error::{Location, Result, recipe},
    profile::Profile,
};

/// A place in the recipe's text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pos {
    pub line: u64,
    pub column: u64,
}

impl Pos {
    pub(crate) fn of<T>(spanned: &Spanned<T>) -> Self {
        Self {
            line: spanned.referenced.line(),
            column: spanned.referenced.column(),
        }
    }

    /// `at`, at this place.
    pub fn on(self, at: &Location) -> Location {
        at.clone().at_line(self.line, self.column)
    }
}

/// A target, package or module name: lower-case ASCII letters, digits, `-`,
/// `_` and `+`, starting with a letter or digit.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(try_from = "String")]
pub struct Name(String);

impl Name {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Name {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let mut bytes = text.bytes();
        let valid = bytes
            .next()
            .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
            && bytes.all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_+".contains(&byte)
            })
            && text.len() <= 64;
        if valid {
            Ok(Self(text))
        } else {
            Err(format!(
                "{text:?} is not a name: use lower-case letters, digits, -, _ and +"
            ))
        }
    }
}

impl fmt::Display for Name {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl JsonSchema for Name {
    fn schema_name() -> Cow<'static, str> {
        "Name".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "pattern": "^[a-z0-9][a-z0-9_+-]{0,63}$"
        })
    }
}

/// A mapping read in the order it is written, each key once.
#[derive(Clone, Debug)]
pub(crate) struct Entries<K, V>(pub Vec<Entry<K, V>>);

#[derive(Clone, Debug)]
pub(crate) struct Entry<K, V> {
    pub key: K,
    pub pos: Pos,
    pub value: V,
}

impl<'de, K, V> Deserialize<'de> for Entries<K, V>
where
    K: DeserializeOwned + Ord + Clone + fmt::Display,
    V: DeserializeOwned,
{
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(EntriesVisitor(PhantomData))
    }
}

struct EntriesVisitor<K, V>(PhantomData<(K, V)>);

impl<'de, K, V> Visitor<'de> for EntriesVisitor<K, V>
where
    K: DeserializeOwned + Ord + Clone + fmt::Display,
    V: DeserializeOwned,
{
    type Value = Entries<K, V>;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("a mapping")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut seen = BTreeSet::new();
        let mut entries = Vec::new();
        while let Some(key) = map.next_key::<Spanned<K>>()? {
            if !seen.insert(key.value.clone()) {
                return Err(de::Error::custom(format!("{} is listed twice", key.value)));
            }
            let value = map.next_value::<V>()?;
            entries.push(Entry {
                pos: Pos::of(&key),
                key: key.value,
                value,
            });
        }
        Ok(Entries(entries))
    }
}

impl<K: JsonSchema, V: JsonSchema> JsonSchema for Entries<K, V> {
    fn schema_name() -> Cow<'static, str> {
        format!("Entries_{}_{}", K::schema_name(), V::schema_name()).into()
    }

    fn inline_schema() -> bool {
        true
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let key = generator.subschema_for::<K>();
        let value = generator.subschema_for::<V>();
        json_schema!({
            "type": "object",
            "propertyNames": key,
            "additionalProperties": value
        })
    }
}

/// What happens when two packages place the same path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Collisions {
    /// The later package's file replaces the earlier one's.
    #[default]
    Overwrite,
    /// The earlier package's file stays.
    KeepFirst,
    /// Two different files at one path stop the build.
    Error,
}

/// A size in bytes: a number, or a number and a unit (B, KiB, MiB, GiB, TiB).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ByteSize(pub u64);

impl<'de> Deserialize<'de> for ByteSize {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SizeVisitor;
        impl Visitor<'_> for SizeVisitor {
            type Value = ByteSize;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("a size, such as 8 GiB")
            }

            fn visit_u64<E: de::Error>(self, bytes: u64) -> Result<ByteSize, E> {
                if bytes == 0 {
                    return Err(E::custom("a limit of 0 would refuse everything"));
                }
                Ok(ByteSize(bytes))
            }

            fn visit_str<E: de::Error>(self, text: &str) -> Result<ByteSize, E> {
                ByteSize::parse(text).map_err(E::custom)
            }
        }
        deserializer.deserialize_any(SizeVisitor)
    }
}

impl ByteSize {
    fn parse(text: &str) -> Result<Self, String> {
        let (number, unit) = text
            .split_once(' ')
            .unwrap_or((text.trim_end_matches(char::is_alphabetic), ""));
        let unit = if unit.is_empty() {
            &text[number.len()..]
        } else {
            unit
        };
        let shift = match unit {
            "" | "B" => 0,
            "KiB" => 10,
            "MiB" => 20,
            "GiB" => 30,
            "TiB" => 40,
            _ => {
                return Err(format!(
                    "{text:?} is not a size: use B, KiB, MiB, GiB or TiB"
                ));
            }
        };
        let number: u64 = number
            .parse()
            .map_err(|_| format!("{text:?} is not a size, such as 8 GiB"))?;
        if number == 0 {
            return Err("a limit of 0 would refuse everything".to_owned());
        }
        number
            .checked_mul(1 << shift)
            .map(Self)
            .ok_or_else(|| format!("{text:?} is too large"))
    }
}

impl JsonSchema for ByteSize {
    fn schema_name() -> Cow<'static, str> {
        "ByteSize".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "A size in bytes, or with a unit, such as 8 GiB.",
            "oneOf": [
                {"type": "integer", "minimum": 1},
                {"type": "string", "pattern": "^0*[1-9][0-9]* ?(B|KiB|MiB|GiB|TiB)?$"}
            ]
        })
    }
}

/// Limits a build keeps to. Each is part of the build's identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct Limits {
    /// The largest file unpacked from an archive.
    pub archive_member: ByteSize,
    /// The most an archive may unpack to, in all.
    pub archive_total: ByteSize,
    /// The most memory a hook may use.
    pub hook_memory: ByteSize,
    /// How long a hook may run, in interrupt ticks.
    pub hook_ticks: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            archive_member: ByteSize(8 << 30),
            archive_total: ByteSize(32 << 30),
            hook_memory: ByteSize(256 << 20),
            hook_ticks: 100_000_000,
        }
    }
}

/// The recipe format's version: only 1 exists.
#[derive(Clone, Copy, Debug)]
struct Version;

impl<'de> Deserialize<'de> for Version {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match u64::deserialize(deserializer)? {
            1 => Ok(Self),
            other => Err(de::Error::custom(format!(
                "recipe format {other} is unknown: this parmentier reads format 1"
            ))),
        }
    }
}

impl JsonSchema for Version {
    fn schema_name() -> Cow<'static, str> {
        "Version".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({"description": "The recipe format's version.", "const": 1})
    }
}

/// A recipe as written.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Recipe")]
pub(crate) struct RawRecipe {
    /// The recipe format's version: 1.
    #[allow(dead_code)] // Checked while reading.
    parmentier: Version,
    /// Limits the build keeps to.
    #[serde(default)]
    limits: Limits,
    /// The trees to build, by name. `parm build` builds them all, or one with --target.
    #[schemars(extend("minProperties" = 1))]
    targets: Entries<Name, RawTarget>,
}

/// A target as written.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Target")]
pub(crate) struct RawTarget {
    /// The filesystem the tree is for: its path rules and size limits.
    profile: Profile,
    /// What happens when two packages place the same path. Default: overwrite.
    #[serde(default)]
    collisions: Collisions,
    /// The packages, by name, placed in the order written.
    #[schemars(extend("minProperties" = 1))]
    packages: Entries<Name, RawPackage>,
}

/// A recipe, read and checked.
#[derive(Clone, Debug)]
pub struct Recipe {
    pub limits: Limits,
    pub targets: Vec<Target>,
}

/// A tree to build.
#[derive(Clone, Debug)]
pub struct Target {
    pub name: Name,
    pub pos: Pos,
    pub profile: Profile,
    pub collisions: Collisions,
    pub packages: Vec<Package>,
}

impl Recipe {
    /// Reads a recipe. Pure: no file is opened and nothing is downloaded.
    pub fn parse(text: &str) -> Result<Self> {
        let raw: RawRecipe = crate::yaml::parse(text)?;
        if raw.targets.0.is_empty() {
            return Err(recipe("the recipe has no targets"));
        }
        let mut targets = Vec::new();
        for target in raw.targets.0 {
            let at = target.pos.on(&Location::default()).target(&target.key);
            if target.value.packages.0.is_empty() {
                return Err(recipe("the target has no packages").at(&at));
            }
            let mut packages = Vec::new();
            for package in target.value.packages.0 {
                let package_at = package.pos.on(&at).package(&package.key);
                packages.push(
                    package
                        .value
                        .into_package(package.key, package.pos, &package_at)?,
                );
            }
            targets.push(Target {
                name: target.key,
                pos: target.pos,
                profile: target.value.profile,
                collisions: target.value.collisions,
                packages,
            });
        }
        Ok(Self {
            limits: raw.limits,
            targets,
        })
    }
}
