// SPDX-License-Identifier: 0BSD
//! Enums written as keys of the mapping around them, and `x-` keys.
//!
//! A package writes its source, the source's options and its placement side
//! by side: `{url: …, sha256: …, unpack: /}`. Each enum here takes its own
//! keys from that mapping, picks its variant by the one tag key present, and
//! reads that variant as a struct that refuses keys it does not take.
//!
//! Serde reads flattened keys from a copy of the mapping, which keeps no line
//! numbers: an error in them points at the mapping, not at the key.
use std::{fmt, marker::PhantomData};

use schemars::{JsonSchema, Schema};
use serde::{
    Deserialize, Deserializer,
    de::{self, DeserializeOwned, IgnoredAny, MapAccess, Visitor},
};
use serde_json::{Map, Value};

/// An externally tagged enum whose tag is one key among the keys its
/// variants take. Each variant is a struct holding its tag key.
pub trait Tagged: DeserializeOwned {
    /// What a variant is, for errors: "source", "placement".
    const WHAT: &'static str;
    /// The tag keys, one per variant.
    const TAGS: &'static [&'static str];
    /// Every key a variant takes, tags included.
    const KEYS: &'static [&'static str];
}

/// The keys a [`KnownKeys`] lets through.
pub trait Known {
    /// Whether `key` belongs to one of the struct's other flattened fields.
    fn knows(key: &str) -> bool;
    /// Whether `x-` keys are allowed, and ignored.
    const EXTENSIONS: bool = false;
}

/// A package's keys: those of `M`, the fields of the struct `E`, and `x-`
/// keys.
impl<M: Known, E: DeserializeOwned> Known for (M, E) {
    fn knows(key: &str) -> bool {
        M::knows(key) || fields::<E>().contains(&key)
    }
    const EXTENSIONS: bool = true;
}

/// The fields serde reads for the struct `T`. A struct with flattened fields
/// states none.
pub fn fields<T: DeserializeOwned>() -> &'static [&'static str] {
    let mut fields = Fields(&[]);
    let _: Result<T, _> = T::deserialize(&mut fields);
    fields.0
}

/// A deserializer that only records the fields a struct asks for.
struct Fields(&'static [&'static str]);

impl<'de> Deserializer<'de> for &mut Fields {
    type Error = de::value::Error;

    fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Self::Error> {
        Err(de::Error::custom("not a struct"))
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        fields: &'static [&'static str],
        _: V,
    ) -> Result<V::Value, Self::Error> {
        self.0 = fields;
        Err(de::Error::custom("fields recorded"))
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes
        byte_buf option unit unit_struct newtype_struct seq tuple tuple_struct map enum
        identifier ignored_any
    }
}

/// No keys of a Generator's own: core packages take none. A package's
/// schema is named after its keys' type, so this one names `Package`.
#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema)]
#[schemars(rename = "Package")]
pub struct NoKeys {}

/// One of `T`'s variants, or none when none of its keys is given. Unlike an
/// `Option`, an error inside the value is reported, not read as `None`.
#[derive(Clone, Debug, JsonSchema)]
#[schemars(with = "Maybe<T>")]
pub struct Implicit<T>(pub Option<T>);

/// The schema of an [`Implicit`]: `T`, or anything. When `T` does not match,
/// none of its keys counts as evaluated, so the `unevaluatedProperties` of
/// the struct around it refuses them.
#[derive(JsonSchema)]
#[schemars(untagged)]
#[allow(dead_code)] // Only its schema is used.
enum Maybe<T> {
    Given(T),
    Absent(Value),
}

/// Exactly one of `T`'s variants.
#[derive(Clone, Debug, JsonSchema)]
#[schemars(transparent)]
pub struct One<T>(pub T);

impl<'de, T: Tagged> Deserialize<'de> for Implicit<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_struct("Implicit", T::KEYS, ImplicitVisitor(PhantomData))
    }
}

impl<'de, T: Tagged> Deserialize<'de> for One<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Implicit::<T>::deserialize(deserializer)?
            .0
            .map(One)
            .ok_or_else(|| de::Error::custom(missing::<T>()))
    }
}

fn missing<T: Tagged>() -> String {
    format!("give a {}: one of {}", T::WHAT, T::TAGS.join(", "))
}

struct ImplicitVisitor<T>(PhantomData<T>);

impl<'de, T: Tagged> Visitor<'de> for ImplicitVisitor<T> {
    type Value = Implicit<T>;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        write!(formatter, "a {}", T::WHAT)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut entries = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            let value = map.next_value::<Value>()?;
            entries.insert(key, value);
        }
        let tags: Vec<&str> = T::TAGS
            .iter()
            .copied()
            .filter(|tag| entries.contains_key(*tag))
            .collect();
        match tags.as_slice() {
            [] if entries.is_empty() => Ok(Implicit(None)),
            [] => Err(de::Error::custom(missing::<T>())),
            [tag] => {
                // `{tag: {every key}}`: the variant named by the tag, read as a struct.
                let tagged = Map::from_iter([((*tag).to_owned(), Value::Object(entries))]);
                T::deserialize(Value::Object(tagged))
                    .map(|value| Implicit(Some(value)))
                    .map_err(de::Error::custom)
            }
            [first, second, ..] => Err(de::Error::custom(format!(
                "give only one {}: `{first}` or `{second}`",
                T::WHAT
            ))),
        }
    }
}

/// Refuses every key of the mapping that is not in `K`, and not an `x-` key
/// when `K` allows those. Flattened first in a struct, it names a typo before
/// any other flattened field is read. Its schema is the struct's
/// `unevaluatedProperties`.
#[derive(Clone, Debug, Default)]
pub struct KnownKeys<K>(pub(crate) PhantomData<K>);

impl<'de, K: Known> Deserialize<'de> for KnownKeys<K> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(KnownKeysVisitor(PhantomData))
    }
}

struct KnownKeysVisitor<K>(PhantomData<K>);

impl<'de, K: Known> Visitor<'de> for KnownKeysVisitor<K> {
    type Value = KnownKeys<K>;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("a mapping")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            map.next_value::<IgnoredAny>()?;
            if K::knows(&key) || (K::EXTENSIONS && key.starts_with("x-")) {
                continue;
            }
            let hint = if K::EXTENSIONS {
                ": your own keys start with x-"
            } else {
                ""
            };
            return Err(de::Error::custom(format!("unknown key `{key}`{hint}")));
        }
        Ok(KnownKeys(PhantomData))
    }
}

/// The schema of a [`Tagged`] enum whose keys sit in the mapping around it:
/// exactly one variant (`oneOf`), and no `additionalProperties` of its own,
/// since the other keys of the mapping are not its. The mapping's
/// `unevaluatedProperties` refuses keys no variant took.
pub fn flattened(schema: &mut Schema) {
    if let Some(Value::Array(variants)) = schema.remove("anyOf") {
        let variants = variants
            .into_iter()
            .map(|mut variant| {
                if let Some(variant) = variant.as_object_mut() {
                    variant.remove("additionalProperties");
                    variant.remove("unevaluatedProperties");
                }
                variant
            })
            .collect();
        schema.insert("oneOf".into(), Value::Array(variants));
    }
}
