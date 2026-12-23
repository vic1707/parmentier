// SPDX-License-Identifier: 0BSD
//! Luau hooks: `transform`, `post` and `check`. Each run gets a new Luau
//! state that holds only what this module gives it.
mod api;
mod codec;
mod sandbox;
#[cfg(test)]
mod tests;

use std::{cell::RefCell, collections::BTreeSet, path::PathBuf};

use mlua::Value;

use self::api::{Access, State};
use crate::{
    Observer,
    archive::Listing,
    blob::{Blob, Readers},
    cache::Cache,
    error::{Error, ErrorKind, Location, Result},
    hash::Sha256,
    plan::{HookPlan, PackagePlan},
    recipe::Limits,
    tree::Tree,
};

/// Runs hooks for one build.
pub(crate) struct Hooks<'a> {
    pub cache: &'a Cache,
    pub limits: &'a Limits,
    pub observer: &'a dyn Observer,
    /// The build identity, which seeds `post` and `check` hooks.
    pub identity: Sha256,
}

/// The seed of a hook run: `SHA-256(input ∥ hook identity)`.
fn seed(input: Sha256, hook: &HookPlan) -> Sha256 {
    Sha256::of(&[input.0, hook.identity.0].concat())
}

fn failed(reason: String, at: &Location) -> Error {
    Error::from(ErrorKind::Hook(reason)).at(at)
}

impl Hooks<'_> {
    /// Runs `package`'s `post` hook, which may change `tree`.
    pub(crate) fn post(
        &self,
        package: &PackagePlan,
        tree: &mut Tree,
        readers: &mut Readers,
    ) -> Result<()> {
        match &package.post {
            Some(hook) => self.on_tree(hook, package, Access::Write(tree), readers),
            None => Ok(()),
        }
    }

    /// Runs `package`'s `check` hook, which reads `tree` only.
    pub(crate) fn check(
        &self,
        package: &PackagePlan,
        tree: &Tree,
        readers: &mut Readers,
    ) -> Result<()> {
        match &package.check {
            Some(hook) => self.on_tree(hook, package, Access::Read(tree), readers),
            None => Ok(()),
        }
    }

    fn on_tree(
        &self,
        hook: &HookPlan,
        package: &PackagePlan,
        access: Access<'_>,
        readers: &mut Readers,
    ) -> Result<()> {
        let label = package.at.place();
        let owner = package.owner();
        let state = RefCell::new(State {
            access,
            readers,
            cache: self.cache,
            owner: &owner,
            policy: package.collisions,
        });
        sandbox::run(
            hook,
            seed(self.identity, hook),
            self.limits,
            |lua, scope, script| {
                api::install_log(lua, scope, self.observer, &label)?;
                api::install_tree(lua, scope, &state)?;
                script.call::<()>(())
            },
        )
        .map_err(|reason| failed(reason, &package.at))
    }

    /// Runs a `transform` hook on a file's bytes, and returns the new file.
    /// The result is cached by the hook's and the input's SHA-256.
    pub(crate) fn transform(
        &self,
        hook: &HookPlan,
        input: &Blob,
        readers: &mut Readers,
        at: &Location,
    ) -> Result<Blob> {
        let reading = |reason: String| Error::from(ErrorKind::Cache(reason)).at(at);
        let sha256 = readers.sha256(input).map_err(reading)?;
        let record = PathBuf::from(format!(
            "transforms/{}/{}",
            hook.identity.hex(),
            sha256.hex()
        ));
        if let Some(done) = self
            .cache
            .record(&record)
            .and_then(|output| self.cache.blob(output))
        {
            return Ok(done);
        }
        let bytes = readers.bytes(input).map_err(reading)?;
        let label = at.place();
        let output = sandbox::run(
            hook,
            seed(sha256, hook),
            self.limits,
            |lua, scope, script| {
                api::install_log(lua, scope, self.observer, &label)?;
                match script.call::<Value>(lua.create_string(&bytes)?)? {
                    Value::String(output) => Ok(output.as_bytes().to_vec()),
                    other => Err(mlua::Error::runtime(format!(
                        "a transform returns the file's new bytes as a string, not a {}",
                        other.type_name()
                    ))),
                }
            },
        )
        .map_err(|reason| failed(reason, at))?;
        let blob = self.cache.store_bytes(&output, None)?;
        if let Blob::File { sha256: output, .. } = &blob {
            self.cache.set_record(&record, output)?;
        }
        Ok(blob)
    }

    /// Runs a `transform` hook on an archive's listing: names of files, and
    /// of folders ending with `/`. It returns the names to keep.
    pub(crate) fn filter(
        &self,
        hook: &HookPlan,
        listing: Listing,
        at: &Location,
    ) -> Result<Listing> {
        let name = |path: &crate::recipe::path::TreePath| path.names().join("/");
        let names: Vec<String> = listing
            .folders
            .iter()
            .map(|folder| format!("{}/", name(folder)))
            .chain(listing.files.iter().map(|file| name(&file.path)))
            .collect();
        let label = at.place();
        let input = Sha256::of(names.join("\n").as_bytes());
        let kept: Vec<String> = sandbox::run(
            hook,
            seed(input, hook),
            self.limits,
            |lua, scope, script| {
                api::install_log(lua, scope, self.observer, &label)?;
                script.call::<Vec<String>>(names.clone()).map_err(|_| {
                    mlua::Error::runtime(
                        "a transform of an archive returns the names to keep, as a list of strings",
                    )
                })
            },
        )
        .map_err(|reason| failed(reason, at))?;
        let kept: BTreeSet<String> = kept.into_iter().collect();
        if let Some(unknown) = kept.iter().find(|kept| !names.contains(kept)) {
            return Err(failed(
                format!("transform hook keeps {unknown:?}, which the archive does not hold"),
                at,
            ));
        }
        Ok(Listing {
            files: listing
                .files
                .into_iter()
                .filter(|file| kept.contains(&name(&file.path)))
                .collect(),
            folders: listing
                .folders
                .into_iter()
                .filter(|folder| kept.contains(&format!("{}/", name(folder))))
                .collect(),
        })
    }
}
