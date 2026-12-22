// SPDX-License-Identifier: 0BSD
//! The recipe, as read from YAML. Reading is pure: it opens no file and no
//! connection.
pub mod hook;
pub mod keyed;
pub mod op;
pub mod package;
pub mod path;
pub mod source;
#[cfg(test)]
mod tests;

use std::{borrow::Cow, collections::BTreeSet, fmt, marker::PhantomData};

use nnn::{NNNewType as _, nnn};
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, DeserializeOwned, MapAccess, Visitor},
};
use serde_saphyr::Spanned;

use self::{
    keyed::{Known, KnownKeys},
    package::Package,
};
use crate::{
    error::{Location, Result, recipe as recipe_error},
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

fn is_name(text: &str) -> bool {
    let mut bytes = text.bytes();
    bytes
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_+".contains(&byte)
        })
}

/// A target or package name: lower-case ASCII letters, digits, `-`, `_` and
/// `+`, starting with a letter or digit, at most 64 of them.
#[nnn(
    derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, JsonSchema, derive_more::Display),
    nnn_derive(TryFrom, Deref),
    validators(
        max_length_or_eq = 64 => "a name is at most 64 characters",
        predicate(with = is_name, error_name = NotAName)
            => "a name holds lower-case letters, digits, -, _ and +, and starts with a letter or digit",
    ),
    attrs(schemars(extend("pattern" = "^[a-z0-9][a-z0-9_+-]{0,63}$"))),
)]
pub struct Name(String);

/// A mapping with at least one entry, read in the order it is written, each
/// key once, with the place of each key.
#[nnn(
    derive(Clone, Debug),
    nnn_derive(IntoIterator, Deref),
    validators(not_empty => "give at least one entry"),
)]
pub struct Entries<K, V>(Vec<Entry<K, V>>);

#[derive(Clone, Debug)]
pub struct Entry<K, V> {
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
        Entries::try_new(entries).map_err(de::Error::custom)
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
            "minProperties": 1,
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

/// A size in bytes, or with a unit, such as 8 GiB.
#[nnn(
    derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize<SizeText>, JsonSchema),
    nnn_derive(TryFrom<SizeText = size_in_bytes>, Deref),
    validators(min = 0 => "a limit of 0 would refuse everything"),
    consts(
        pub(super) DEFAULT_ARCHIVE_MEMBER = 8 << 30,
        pub(super) DEFAULT_ARCHIVE_TOTAL = 32 << 30,
        pub(super) DEFAULT_HOOK_MEMORY = 256 << 20,
    ),
)]
pub struct ByteSize(u64);

/// The size in the largest unit that states it exactly, such as 256 MiB.
impl fmt::Display for ByteSize {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let bytes = **self;
        let (shift, unit) = [(40, "TiB"), (30, "GiB"), (20, "MiB"), (10, "KiB")]
            .into_iter()
            .find(|(shift, _)| bytes.trailing_zeros() >= *shift)
            .unwrap_or((0, "B"));
        write!(formatter, "{} {unit}", bytes >> shift)
    }
}

/// A size as written: a number of bytes, or a number and a unit.
#[derive(Deserialize, JsonSchema)]
#[serde(untagged, expecting = "a size, such as 8 GiB")]
enum SizeText {
    #[schemars(extend("minimum" = 1))]
    Bytes(u64),
    #[schemars(extend("pattern" = "^0*[1-9][0-9]* ?(B|KiB|MiB|GiB|TiB)?$"))]
    Text(String),
}

/// A size as written, in bytes.
fn size_in_bytes(size: SizeText) -> Result<u64, String> {
    let text = match size {
        SizeText::Bytes(bytes) => return Ok(bytes),
        SizeText::Text(text) => text,
    };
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
    number
        .checked_mul(1 << shift)
        .ok_or_else(|| format!("{text:?} is too large"))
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
            archive_member: ByteSize::DEFAULT_ARCHIVE_MEMBER,
            archive_total: ByteSize::DEFAULT_ARCHIVE_TOTAL,
            hook_memory: ByteSize::DEFAULT_HOOK_MEMORY,
            hook_ticks: 100_000_000,
        }
    }
}

/// The recipe format's version: 1.
#[nnn(
    derive(Clone, Copy, Debug, Deserialize, JsonSchema),
    nnn_derive(TryFrom),
    validators(exactly = 1 => "this parmentier reads recipe format 1"),
    attrs(schemars(extend("const" = 1))),
)]
pub struct Version(u64);

/// A recipe: the trees to build. Keys of your own, which parmentier ignores,
/// start with `x-`: notes, such as the firmware a card is made for, and YAML
/// anchors to share.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[schemars(extend("patternProperties" = {"^x-": true}, "unevaluatedProperties" = false))]
pub struct Recipe {
    /// `x-` keys, and the check that every other key is known.
    #[serde(flatten)]
    #[schemars(skip)]
    _keys: KnownKeys<Recipe>,
    /// The recipe format's version: 1.
    #[allow(dead_code)] // Checked while reading.
    parmentier: Version,
    /// Limits the build keeps to.
    #[serde(default)]
    pub limits: Limits,
    /// The trees to build, by name. `parm build` builds them all, or one with --target.
    pub targets: Entries<Name, Target>,
}

/// A tree to build.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Target {
    /// The filesystem the tree is for: its path rules and size limits.
    pub profile: Profile,
    /// What happens when two packages place the same path. Default: overwrite.
    #[serde(default)]
    pub collisions: Collisions,
    /// The packages, by name, placed in the order written.
    pub packages: Entries<Name, Package>,
}

impl Known for Recipe {
    const KEYS: &'static [&'static str] = &[];
    const EXTENSIONS: bool = true;
}

impl Recipe {
    /// Reads a recipe. Pure: no file is opened and nothing is downloaded.
    pub fn parse(text: &str) -> Result<Self> {
        let recipe: Self = crate::yaml::parse(text)?;
        for target in recipe.targets.iter() {
            let at = target.pos.on(&Location::default()).target(&target.key);
            for package in target.value.packages.iter() {
                if !package.value.does_something() {
                    return Err(recipe_error(
                        "the package does nothing: give a source, `files`, `post` or `check`",
                    )
                    .at(&package.pos.on(&at).package(&package.key)));
                }
            }
        }
        Ok(recipe)
    }
}
