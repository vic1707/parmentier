// SPDX-License-Identifier: 0BSD
//! Builds directory trees from declarative, hash-pinned recipes.
pub mod error;
pub mod hash;
pub mod profile;
pub mod recipe;
pub mod schema;
mod yaml;

pub use self::{
    error::{Error, ErrorKind, Location, Result},
    hash::Sha256,
    recipe::Recipe,
};
