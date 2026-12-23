// SPDX-License-Identifier: 0BSD
//! What a script can use besides the standard libraries: `tree`, `log`,
//! `print`, `sha256` and the codecs.
use std::cell::RefCell;

use globset::GlobBuilder;
use mlua::{Lua, Scope, Value, Variadic};

use crate::{
    Observer,
    archive::FILE_MODE,
    blob::{Blob, Readers},
    cache::Cache,
    hash::Sha256,
    recipe::{Collisions, path::TreePath},
    tree::{Node, Owner, Tree},
};

/// Installs what needs nothing from the build: `sha256` and the codecs.
pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let globals = lua.globals();
    globals.set(
        "sha256",
        lua.create_function(|_, bytes: mlua::LuaString| Ok(Sha256::of(&bytes.as_bytes()).hex()))?,
    )?;
    super::codec::install(lua)
}

/// Installs `log` and `print`, which go to `observer`, labelled with `label`.
pub(super) fn install_log<'scope, 'env>(
    lua: &Lua,
    scope: &'scope Scope<'scope, 'env>,
    observer: &'env dyn Observer,
    label: &'env str,
) -> mlua::Result<()> {
    let text = |values: Variadic<Value>| -> mlua::Result<String> {
        let parts: Vec<String> = values
            .iter()
            .map(Value::to_string)
            .collect::<mlua::Result<_>>()?;
        Ok(parts.join("\t"))
    };
    let info = scope.create_function(move |_, values: Variadic<Value>| {
        observer.info(&format!("{label}: {}", text(values)?));
        Ok(())
    })?;
    let warn = scope.create_function(move |_, values: Variadic<Value>| {
        observer.notice(&format!("{label}: {}", text(values)?));
        Ok(())
    })?;
    let log = lua.create_table()?;
    log.set("info", info.clone())?;
    log.set("warn", warn)?;
    log.set_readonly(true);
    let globals = lua.globals();
    globals.set("log", log)?;
    globals.set("print", info)
}

/// The tree a hook sees: read-write in `post`, read-only in `check`.
pub(super) enum Access<'a> {
    Write(&'a mut Tree),
    Read(&'a Tree),
}

/// What the `tree` functions work on.
pub(super) struct State<'a> {
    pub access: Access<'a>,
    pub readers: &'a mut Readers,
    pub cache: &'a Cache,
    /// The package whose hook runs: it owns what the hook writes.
    pub owner: &'a Owner,
    /// The policy for writes onto another package's file.
    pub policy: Collisions,
}

impl State<'_> {
    fn tree(&self) -> &Tree {
        match &self.access {
            Access::Write(tree) => tree,
            Access::Read(tree) => tree,
        }
    }

    fn tree_mut(&mut self) -> mlua::Result<&mut Tree> {
        match &mut self.access {
            Access::Write(tree) => Ok(tree),
            Access::Read(_) => Err(read_only()),
        }
    }

    fn file(&self, path: &TreePath) -> mlua::Result<&Node> {
        self.tree().file(path).ok_or_else(|| {
            let what = if self.tree().is_folder(path) {
                "is a folder, not a file"
            } else {
                "is not in the tree"
            };
            mlua::Error::runtime(format!("{path} {what}"))
        })
    }

    /// Writes a file owned by the hook's package.
    fn put(&mut self, path: TreePath, blob: Blob, mode: u32) -> mlua::Result<()> {
        let node = Node {
            path,
            blob,
            mode,
            owner: self.owner.clone(),
        };
        let Self {
            access,
            readers,
            policy,
            ..
        } = self;
        match access {
            Access::Write(tree) => tree
                .write(node, *policy, readers)
                .map_err(mlua::Error::runtime),
            Access::Read(_) => Err(read_only()),
        }
    }
}

fn read_only() -> mlua::Error {
    mlua::Error::runtime("a check hook cannot change the tree: change it in a post hook")
}

fn path(text: &str) -> mlua::Result<TreePath> {
    TreePath::parse(text).map_err(mlua::Error::runtime)
}

fn failure(error: impl std::fmt::Display) -> mlua::Error {
    mlua::Error::runtime(error.to_string())
}

/// Installs `tree`, whose functions work on `state`.
pub(super) fn install_tree<'scope, 'env>(
    lua: &Lua,
    scope: &'scope Scope<'scope, 'env>,
    state: &'env RefCell<State<'env>>,
) -> mlua::Result<()> {
    let tree = lua.create_table()?;
    tree.set(
        "read",
        scope.create_function(|lua, (_, at): (Value, String)| {
            let mut state = state.borrow_mut();
            let blob = state.file(&path(&at)?)?.blob.clone();
            let bytes = state.readers.bytes(&blob).map_err(failure)?;
            lua.create_string(bytes)
        })?,
    )?;
    tree.set(
        "write",
        scope.create_function(|_, (_, at, bytes): (Value, String, mlua::LuaString)| {
            let at = path(&at)?;
            let mut state = state.borrow_mut();
            state.tree_mut()?;
            let mode = state.tree().file(&at).map_or(FILE_MODE, |file| file.mode);
            let blob = state
                .cache
                .store_bytes(&bytes.as_bytes(), None)
                .map_err(failure)?;
            state.put(at, blob, mode)
        })?,
    )?;
    tree.set(
        "copy",
        scope.create_function(|_, (_, from, to): (Value, String, String)| {
            let mut state = state.borrow_mut();
            state.tree_mut()?;
            let file = state.file(&path(&from)?)?;
            let (blob, mode) = (file.blob.clone(), file.mode);
            state.put(path(&to)?, blob, mode)
        })?,
    )?;
    tree.set(
        "remove",
        scope.create_function(|_, (_, at): (Value, String)| {
            let at = path(&at)?;
            state
                .borrow_mut()
                .tree_mut()?
                .remove(&at)
                .map_err(mlua::Error::runtime)?;
            Ok(())
        })?,
    )?;
    tree.set(
        "rename",
        scope.create_function(|_, (_, from, to): (Value, String, String)| {
            let (from, to) = (path(&from)?, path(&to)?);
            if to.strip(&from).is_some() {
                return Err(mlua::Error::runtime(format!(
                    "{from} cannot move into itself, to {to}"
                )));
            }
            let mut state = state.borrow_mut();
            let (files, folders) = state
                .tree_mut()?
                .remove(&from)
                .map_err(mlua::Error::runtime)?;
            let owner = state.owner.clone();
            for folder in folders {
                let moved = to.join(&folder.strip(&from).unwrap_or_default());
                state
                    .tree_mut()?
                    .add_folder(&moved, &owner)
                    .map_err(mlua::Error::runtime)?;
            }
            for file in files {
                let moved = to.join(&file.path.strip(&from).unwrap_or_default());
                state.put(moved, file.blob, file.mode)?;
            }
            Ok(())
        })?,
    )?;
    tree.set(
        "exists",
        scope.create_function(|_, (_, at): (Value, String)| {
            let at = path(&at)?;
            let state = state.borrow();
            Ok(state.tree().file(&at).is_some() || state.tree().is_folder(&at))
        })?,
    )?;
    tree.set(
        "glob",
        scope.create_function(|_, (_, pattern): (Value, String)| {
            let state = state.borrow();
            let rooted = match pattern.strip_prefix('/') {
                Some(_) => pattern.clone(),
                None => format!("/{pattern}"),
            };
            let matcher = GlobBuilder::new(&rooted)
                .literal_separator(true)
                .case_insensitive(state.tree().profile().is_fat())
                .build()
                .map_err(|error| mlua::Error::runtime(format!("{pattern:?}: {error}")))?
                .compile_matcher();
            let found: Vec<String> = state
                .tree()
                .files()
                .map(|file| file.path.to_string())
                .filter(|path| matcher.is_match(path))
                .collect();
            Ok(found)
        })?,
    )?;
    tree.set(
        "size",
        scope.create_function(|_, (_, at): (Value, String)| {
            let state = state.borrow();
            #[allow(clippy::cast_precision_loss)] // Exact up to 8 PiB.
            Ok(state.file(&path(&at)?)?.blob.size() as f64)
        })?,
    )?;
    tree.set(
        "mode",
        scope.create_function(|_, (_, at, mode): (Value, String, Option<u32>)| {
            let at = path(&at)?;
            let mut state = state.borrow_mut();
            let Some(mode) = mode else {
                return Ok(state.file(&at)?.mode);
            };
            if mode > 0o777 {
                return Err(mlua::Error::runtime(format!(
                    "{mode:#o} is not a mode: give permission bits, at most 0o777 (511)"
                )));
            }
            state
                .tree_mut()?
                .set_mode(&at, mode)
                .map_err(mlua::Error::runtime)?;
            Ok(mode)
        })?,
    )?;
    tree.set(
        "owner",
        scope.create_function(|_, (_, at): (Value, String)| {
            let at = path(&at)?;
            let state = state.borrow();
            let tree = state.tree();
            match (tree.file(&at), tree.folder_owner(&at)) {
                (Some(file), _) => Ok(file.owner.package.to_string()),
                (None, Some(owner)) => Ok(owner.package.to_string()),
                (None, None) => Err(mlua::Error::runtime(format!("{at} is not in the tree"))),
            }
        })?,
    )?;
    tree.set_readonly(true);
    lua.globals().set("tree", tree)
}
