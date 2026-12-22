// SPDX-License-Identifier: 0BSD
//! Generators: target keys a host crate adds, such as `apps`. Each reads its
//! settings and turns them into packages. They are known when the host is
//! built, and a recipe is read with them:
//! `Recipe::parse_with::<(Apps,)>(text)`.
use std::{fmt, sync::Arc};

use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::de::{DeserializeOwned, MapAccess};

use crate::{
    archive::Listing,
    error::Result,
    plan::{PackagePlan, PlanCx},
    recipe::path::{DirPath, FilePath},
    tree::Tree,
};

/// A target key and the packages it implies.
pub trait Generator: 'static {
    /// The target key, such as `apps`.
    const KEY: &'static str;
    /// The key's value, as the recipe gives it. A recipe's line numbers
    /// reach its errors.
    type Settings: DeserializeOwned + JsonSchema + fmt::Debug + Send + Sync;

    /// Turns the settings into packages. Pure: no I/O.
    fn plan(settings: &Self::Settings, cx: &mut PlanCx<'_>) -> Result<Vec<PackagePlan>>;
}

/// The Generators a recipe is read with: `()` for none, or a tuple of up
/// to eight.
pub trait Generators: 'static {
    /// Their keys.
    fn keys() -> Vec<&'static str>;

    /// Reads `key`'s value straight from the recipe, when `key` is theirs.
    #[doc(hidden)]
    fn read<'de, A: MapAccess<'de>>(
        key: &str,
        map: &mut A,
    ) -> Result<Option<Arc<dyn Planned>>, A::Error>;

    /// The schema of each key's value.
    fn schemas(generator: &mut SchemaGenerator) -> Vec<(&'static str, Schema)>;
}

/// A Generator's settings, read and ready to plan its packages.
pub trait Planned: fmt::Debug + Send + Sync {
    /// The Generator's key.
    fn key(&self) -> &'static str;
    fn plan(&self, cx: &mut PlanCx<'_>) -> Result<Vec<PackagePlan>>;
}

struct Given<G: Generator>(G::Settings);

impl<G: Generator> fmt::Debug for Given<G> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_tuple(G::KEY).field(&self.0).finish()
    }
}

impl<G: Generator> Planned for Given<G> {
    fn key(&self) -> &'static str {
        G::KEY
    }

    fn plan(&self, cx: &mut PlanCx<'_>) -> Result<Vec<PackagePlan>> {
        G::plan(&self.0, cx)
    }
}

impl Generators for () {
    fn keys() -> Vec<&'static str> {
        Vec::new()
    }

    fn read<'de, A: MapAccess<'de>>(
        _: &str,
        _: &mut A,
    ) -> Result<Option<Arc<dyn Planned>>, A::Error> {
        Ok(None)
    }

    fn schemas(_: &mut SchemaGenerator) -> Vec<(&'static str, Schema)> {
        Vec::new()
    }
}

macro_rules! generators {
    ($($generator:ident),+) => {
        impl<$($generator: Generator),+> Generators for ($($generator,)+) {
            fn keys() -> Vec<&'static str> {
                vec![$($generator::KEY),+]
            }

            fn read<'de, Map: MapAccess<'de>>(
                key: &str,
                map: &mut Map,
            ) -> Result<Option<Arc<dyn Planned>>, Map::Error> {
                $(
                    if key == $generator::KEY {
                        let settings = map.next_value::<<$generator as Generator>::Settings>()?;
                        return Ok(Some(Arc::new(Given::<$generator>(settings))));
                    }
                )+
                Ok(None)
            }

            fn schemas(generator: &mut SchemaGenerator) -> Vec<(&'static str, Schema)> {
                vec![$(
                    ($generator::KEY, generator.subschema_for::<<$generator as Generator>::Settings>())
                ),+]
            }
        }
    };
}

generators!(G1);
generators!(G1, G2);
generators!(G1, G2, G3);
generators!(G1, G2, G3, G4);
generators!(G1, G2, G3, G4, G5);
generators!(G1, G2, G3, G4, G5, G6);
generators!(G1, G2, G3, G4, G5, G6, G7);
generators!(G1, G2, G3, G4, G5, G6, G7, G8);

/// A placement only a Generator knows, such as an app's folder.
pub trait Place: fmt::Debug + Send + Sync {
    /// Where the archive's files and folders go: the listing, its paths
    /// now paths in the tree. The archive is listed, not read.
    fn place(&self, listing: &Listing) -> Result<Listing, String>;

    /// Checks the tree once every hook ran, such as "apps/x/ holds
    /// boot.dol".
    fn check(&self, _tree: &Tree) -> Result<(), String> {
        Ok(())
    }

    /// A canonical form, part of the build identity.
    fn describe(&self) -> serde_json::Value;
}

/// Files only a Generator can make, computed from the contents of the inputs
/// it planned, such as a memory card gathered from save files. The inputs are
/// fetched and checked as any source is.
pub trait Derive: fmt::Debug + Send + Sync {
    /// The files and folders, made from the inputs' bytes in the order they
    /// were planned. Inputs are read whole: they are meant to be small.
    fn derive(&self, inputs: &[Vec<u8>]) -> Result<Derived, String>;

    /// Checks the tree once every hook ran, such as "the theme the config
    /// names has files".
    fn check(&self, _tree: &Tree) -> Result<(), String> {
        Ok(())
    }

    /// A canonical form, part of the build identity.
    fn describe(&self) -> serde_json::Value;
}

/// What a [`Derive`] makes.
#[derive(Clone, Debug, Default)]
pub struct Derived {
    /// Each file's path and bytes.
    pub files: Vec<(FilePath, Vec<u8>)>,
    /// Folders the tree holds even when no file lies in them.
    pub folders: Vec<DirPath>,
}
