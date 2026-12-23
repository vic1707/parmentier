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

use std::{borrow::Cow, collections::BTreeSet, fmt, marker::PhantomData, sync::Arc};

use nnn::{NNNewType as _, nnn};
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, DeserializeOwned, DeserializeSeed, MapAccess, Visitor},
};
use serde_json::json;
use serde_saphyr::Spanned;

use self::{
    keyed::{Known, KnownKeys},
    package::{Archive, Package},
    path::RelativePath,
};
use crate::{
    error::{Location, Result, recipe as recipe_error},
    generator::{Generators, Planned},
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
    derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize, JsonSchema, derive_more::Display),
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
        EntriesSeed(PhantomData, PhantomData::<V>).deserialize(deserializer)
    }
}

/// Reads [`Entries`] whose values `S` reads.
struct EntriesSeed<K, S>(PhantomData<K>, S);

impl<'de, K, S> DeserializeSeed<'de> for EntriesSeed<K, S>
where
    K: DeserializeOwned + Ord + Clone + fmt::Display,
    S: DeserializeSeed<'de> + Clone,
{
    type Value = Entries<K, S::Value>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de, K, S> Visitor<'de> for EntriesSeed<K, S>
where
    K: DeserializeOwned + Ord + Clone + fmt::Display,
    S: DeserializeSeed<'de> + Clone,
{
    type Value = Entries<K, S::Value>;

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
            let value = map.next_value_seed(self.1.clone())?;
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
// `G` are the Generators whose keys its targets may hold.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(bound(deserialize = "G: Generators"))]
#[schemars(
    rename = "Recipe",
    bound = "G: Generators",
    extend("patternProperties" = {"^x-": true}, "unevaluatedProperties" = false)
)]
pub struct Recipe<G = ()> {
    /// `x-` keys, and the check that every other key is known.
    #[serde(flatten)]
    #[schemars(skip)]
    _keys: KnownKeys<Recipe<G>>,
    /// The recipe format's version: 1.
    #[allow(dead_code)] // Checked while reading.
    parmentier: Version,
    /// Limits the build keeps to.
    #[serde(default)]
    pub limits: Limits,
    /// The trees to build, by name. `parm build` builds them all, or one with --target.
    pub targets: Entries<Name, Target<G>>,
}

/// A tree to build. Keys of your own, which parmentier ignores, start with
/// `x-`.
#[derive(Clone, Debug, JsonSchema)]
#[schemars(
    rename = "Target",
    bound = "G: Generators",
    deny_unknown_fields,
    extend("patternProperties" = {"^x-": true})
)]
pub struct Target<G = ()> {
    /// The filesystem the tree is for: its path rules and size limits.
    pub profile: Profile,
    /// What happens when two packages place the same path. Default:
    /// overwrite. Two parts placing one path is always an error.
    #[schemars(default)]
    pub collisions: Collisions,
    /// The packages, by name, placed in the order written.
    #[schemars(transform = not_null)]
    pub packages: Option<Entries<Name, Package>>,
    // The Generators' keys, in the order written. Their packages come after
    // `packages`.
    #[schemars(flatten, with = "GeneratorKeys<G, Target>")]
    pub generated: Vec<Generated>,
    /// Named groups of packages that go in the same tree, after the
    /// target's own, such as the files of one game.
    #[schemars(transform = not_null, with = "Option<Entries<Name, PartSchema<G>>>")]
    pub parts: Option<Entries<Name, Part>>,
    /// What `parm diff --untracked` and `parm sync --prune` leave out among
    /// the card's files the recipe does not place, such as what the device
    /// writes there itself: `/Nintendo`, `/**/._*`.
    #[schemars(default)]
    pub ignore: Vec<path::CardGlob>,
    #[schemars(skip)]
    _generators: PhantomData<fn() -> G>,
}

/// A named group of a target's packages. It takes the target's profile and
/// `collisions`, and holds no parts of its own. Its Generators' keys are
/// read with the target's.
#[derive(Clone, Debug)]
pub struct Part {
    pub packages: Option<Entries<Name, Package>>,
    pub generated: Vec<Generated>,
}

// A part's schema, with the Generators `G`. Its doc is the schema's.
/// A named group of a target's packages, which go in the target's tree. It
/// takes the target's profile and `collisions`. Keys of your own start with
/// `x-`.
#[derive(JsonSchema)]
#[schemars(
    rename = "Part",
    bound = "G: Generators",
    deny_unknown_fields,
    extend("patternProperties" = {"^x-": true})
)]
#[allow(dead_code)] // Only its schema is used.
struct PartSchema<G> {
    /// The packages, by name, placed in the order written. Their names differ
    /// from those of the target's other packages.
    #[schemars(transform = not_null)]
    packages: Option<Entries<Name, Package>>,
    // The Generators' keys, in the order written, after `packages`.
    #[schemars(flatten, with = "GeneratorKeys<G, Part>")]
    generated: Vec<Generated>,
    #[schemars(skip)]
    _generators: PhantomData<fn() -> G>,
}

impl<G> Target<G> {
    /// The target, its Generators' keys already read: a recipe holds targets
    /// read with different Generators this way, such as wiiform's `sd` with
    /// `bootmii` and `usb` with `rvloader`.
    pub fn erased(self) -> Target {
        Target {
            profile: self.profile,
            collisions: self.collisions,
            packages: self.packages,
            generated: self.generated,
            parts: self.parts,
            ignore: self.ignore,
            _generators: PhantomData,
        }
    }
}

/// An optional key's schema, which `null` does not satisfy: leaving the key
/// out is the way to give none.
fn not_null(schema: &mut Schema) {
    if let Some(serde_json::Value::Array(types)) = schema.get_mut("type") {
        types.retain(|kind| kind != "null");
        if let [only] = types.as_slice() {
            let only = only.clone();
            schema.insert("type".into(), only);
        }
    }
}

/// A Generator's key in a target, and its settings.
#[derive(Clone, Debug)]
pub struct Generated {
    pub pos: Pos,
    pub settings: Arc<dyn Planned>,
}

/// A Generator's packages: core packages whose main source is an
/// [`Archive`] the Generator places, with keys of its own `E`, and `files`
/// below the package's folder.
pub type Packages<E> = Entries<Name, Package<Archive, E, RelativePath>>;

/// A target or a part: its own keys, and what it is called in errors.
pub trait Holder {
    const WHAT: &'static str;
    /// Its own keys, before the Generators'.
    const KEYS: &'static [&'static str];
    /// Its keys that place something, before the Generators'.
    const PLACING: &'static [&'static str];
}

impl<G> Holder for Target<G> {
    const WHAT: &'static str = "target";
    const KEYS: &'static [&'static str] = &["profile", "collisions", "packages", "parts", "ignore"];
    const PLACING: &'static [&'static str] = &["packages", "parts"];
}

impl Holder for Part {
    const WHAT: &'static str = "part";
    const KEYS: &'static [&'static str] = &["packages"];
    const PLACING: &'static [&'static str] = &["packages"];
}

/// Every key a target or a part may hold, as read.
struct Keys {
    profile: Option<Profile>,
    collisions: Option<Collisions>,
    packages: Option<Entries<Name, Package>>,
    generated: Vec<Generated>,
    parts: Option<Entries<Name, Part>>,
    ignore: Option<Vec<path::CardGlob>>,
}

impl<'de, G: Generators> Deserialize<'de> for Target<G> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let keys = deserializer.deserialize_map(HolderVisitor::<G, Self>(PhantomData))?;
        Ok(Target {
            profile: keys
                .profile
                .ok_or_else(|| de::Error::missing_field("profile"))?,
            collisions: keys.collisions.unwrap_or_default(),
            packages: keys.packages,
            generated: keys.generated,
            parts: keys.parts,
            ignore: keys.ignore.unwrap_or_default(),
            _generators: PhantomData,
        })
    }
}

/// Reads a [`Part`] whose Generators' keys `G` reads.
struct PartSeed<G>(PhantomData<fn() -> G>);

impl<G> Clone for PartSeed<G> {
    fn clone(&self) -> Self {
        Self(PhantomData)
    }
}

impl<'de, G: Generators> DeserializeSeed<'de> for PartSeed<G> {
    type Value = Part;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Part, D::Error> {
        let keys = deserializer.deserialize_map(HolderVisitor::<G, Part>(PhantomData))?;
        Ok(Part {
            packages: keys.packages,
            generated: keys.generated,
        })
    }
}

struct HolderVisitor<G, H>(PhantomData<(G, H)>);

impl<'de, G: Generators, H: Holder> Visitor<'de> for HolderVisitor<G, H> {
    type Value = Keys;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        write!(formatter, "a {}", H::WHAT)
    }

    /// Reads each key's value straight from the recipe, so errors inside it
    /// keep their line.
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut keys = Keys {
            profile: None,
            collisions: None,
            packages: None,
            generated: Vec::new(),
            parts: None,
            ignore: None,
        };
        while let Some(key) = map.next_key::<Spanned<HolderKey<G, H>>>()? {
            match key.value.0.as_str() {
                "profile" => keys.profile = Some(map.next_value()?),
                "collisions" => keys.collisions = Some(map.next_value()?),
                "packages" => keys.packages = Some(map.next_value()?),
                "ignore" => keys.ignore = Some(map.next_value()?),
                "parts" => {
                    let seed = EntriesSeed(PhantomData, PartSeed::<G>(PhantomData));
                    keys.parts = Some(map.next_value_seed(seed)?);
                }
                own if own.starts_with("x-") => {
                    map.next_value::<de::IgnoredAny>()?;
                }
                other => {
                    // Known: `HolderKey` checked it.
                    if let Some(settings) = G::read(other, &mut map)? {
                        keys.generated.push(Generated {
                            pos: Pos::of(&key),
                            settings,
                        });
                    }
                }
            }
        }
        if keys.packages.is_none() && keys.parts.is_none() && keys.generated.is_empty() {
            let placing: Vec<String> = H::PLACING
                .iter()
                .copied()
                .chain(G::keys())
                .map(|key| format!("`{key}`"))
                .collect();
            return Err(de::Error::custom(format!(
                "the {} places nothing: give {}",
                H::WHAT,
                either(&placing)
            )));
        }
        Ok(keys)
    }
}

/// "a", "a or b", "a, b or c".
fn either(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [only] => only.clone(),
        [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
    }
}

/// A target's or a part's key, refused where it is written when it does not
/// take it.
struct HolderKey<G, H>(String, PhantomData<(G, H)>);

impl<'de, G: Generators, H: Holder> Deserialize<'de> for HolderKey<G, H> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let key = String::deserialize(deserializer)?;
        let keys: Vec<&str> = H::KEYS.iter().copied().chain(G::keys()).collect();
        if !keys.contains(&key.as_str()) && !key.starts_with("x-") {
            return Err(de::Error::custom(format!(
                "unknown key `{key}`: a {} takes {}; your own keys start with x-",
                H::WHAT,
                keys.join(", ")
            )));
        }
        Ok(Self(key, PhantomData))
    }
}

/// The schema of the Generators' keys, flattened into a target's or a
/// part's, which needs one of the keys that place something.
struct GeneratorKeys<G, H>(PhantomData<(G, H)>);

impl<G: Generators, H: Holder> JsonSchema for GeneratorKeys<G, H> {
    fn schema_name() -> Cow<'static, str> {
        "GeneratorKeys".into()
    }

    fn inline_schema() -> bool {
        true
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let schemas = G::schemas(generator);
        let required: Vec<serde_json::Value> = H::PLACING
            .iter()
            .copied()
            .chain(schemas.iter().map(|(key, _)| *key))
            .map(|key| json!({"required": [key]}))
            .collect();
        let properties: serde_json::Map<String, serde_json::Value> = schemas
            .into_iter()
            .map(|(key, schema)| (key.to_owned(), schema.to_value()))
            .collect();
        match (properties.is_empty(), required.as_slice()) {
            (true, [only]) => {
                let mut schema = json_schema!({"type": "object"});
                if let Some(required) = only.get("required") {
                    schema.insert("required".into(), required.clone());
                }
                schema
            }
            (true, _) => json_schema!({"type": "object", "anyOf": required}),
            (false, _) => {
                json_schema!({"type": "object", "properties": properties, "anyOf": required})
            }
        }
    }
}

impl<G> Known for Recipe<G> {
    fn knows(_: &str) -> bool {
        false
    }
    const EXTENSIONS: bool = true;
}

impl Recipe {
    /// Reads a recipe. Pure: no file is opened and nothing is downloaded.
    pub fn parse(text: &str) -> Result<Self> {
        Self::parse_with(text)
    }

    /// Reads a recipe whose targets may hold the keys of the Generators `G`.
    pub fn parse_with<G: Generators>(text: &str) -> Result<Recipe<G>> {
        crate::yaml::parse::<Recipe<G>>(text)?.checked()
    }
}

impl<G: Generators> Recipe<G> {
    /// A recipe of targets a host read in its own format, such as wiiform's
    /// `sd` and `usb` keys. Checked as [`Recipe::parse_with`] checks.
    pub fn from_targets(targets: Vec<Entry<Name, Target<G>>>, limits: Limits) -> Result<Self> {
        let targets = Entries::try_new(targets).map_err(|error| recipe_error(error.to_string()))?;
        Self {
            _keys: KnownKeys(PhantomData),
            parmentier: Version::try_new(1).map_err(|error| recipe_error(error.to_string()))?,
            limits,
            targets,
        }
        .checked()
    }

    /// Refuses a package that does nothing.
    fn checked(self) -> Result<Self> {
        let recipe = self;
        for target in recipe.targets.iter() {
            let at = target.pos.on(&Location::default()).target(&target.key);
            let parts = target.value.parts.iter().flat_map(|parts| parts.iter());
            let held = std::iter::once((at.clone(), &target.value.packages))
                .chain(parts.map(|part| (part.pos.on(&at).part(&part.key), &part.value.packages)));
            for (at, package) in held.flat_map(|(at, packages)| {
                packages
                    .iter()
                    .flat_map(|packages| packages.iter())
                    .map(move |package| (at.clone(), package))
            }) {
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
