// SPDX-License-Identifier: 0BSD
//! A new, locked-down Luau state for each hook run, with limits on its
//! memory and its running time.
use std::{cell::Cell, rc::Rc};

use mlua::{Function, Lua, LuaOptions, Scope, StdLib, Table, Value, VmState};

use crate::{hash::Sha256, plan::HookPlan, recipe::Limits};

/// Globals the libraries define that a hook must not have. `print` comes
/// back as `log.info`.
const REMOVED: &[&str] = &[
    "require",
    "getfenv",
    "setfenv",
    "loadstring",
    "load",
    "collectgarbage",
    "gcinfo",
    "newproxy",
    "print",
];

/// Runs `hook` in a new state seeded with `seed`. `body` installs what the
/// hook may use, then calls the loaded script.
pub(crate) fn run<'env, R>(
    hook: &HookPlan,
    seed: Sha256,
    limits: &Limits,
    body: impl for<'scope> FnOnce(&Lua, &'scope Scope<'scope, 'env>, Function) -> mlua::Result<R>,
) -> Result<R, String> {
    let ran_out = Rc::new(Cell::new(false));
    let result = new(seed, limits, Rc::clone(&ran_out)).and_then(|lua| {
        lua.scope(|scope| {
            let script = lua
                .load(&*hook.script)
                .set_name(format!("={}", hook.name))
                .into_function()?;
            body(&lua, scope, script)
        })
    });
    result.map_err(|error| describe(hook, limits, &error, ran_out.get()))
}

/// A state with the allowed libraries only, seeded, sandboxed and limited.
fn new(seed: Sha256, limits: &Limits, ran_out: Rc<Cell<bool>>) -> mlua::Result<Lua> {
    let libraries =
        StdLib::STRING | StdLib::TABLE | StdLib::MATH | StdLib::UTF8 | StdLib::BUFFER | StdLib::BIT;
    let lua = Lua::new_with(libraries, LuaOptions::default())?;
    let globals = lua.globals();
    for name in REMOVED {
        globals.raw_set(*name, Value::Nil)?;
    }
    let math: Table = globals.get("math")?;
    let [a, b, c, d, ..] = seed.0;
    // Luau takes a 32-bit seed.
    math.get::<Function>("randomseed")?
        .call::<()>(i32::from_le_bytes([a, b, c, d]))?;
    math.raw_set("randomseed", Value::Nil)?;
    super::api::install(&lua)?;
    lua.sandbox(true)?;
    lua.set_memory_limit(usize::try_from(*limits.hook_memory).unwrap_or(usize::MAX))?;
    let budget = limits.hook_ticks;
    let ticks = Cell::new(0_u64);
    lua.set_interrupt(move |_| {
        ticks.set(ticks.get().saturating_add(1));
        if ticks.get() > budget {
            ran_out.set(true);
            return Err(mlua::Error::runtime("out of ticks"));
        }
        Ok(VmState::Continue)
    });
    Ok(lua)
}

/// The error as the user reads it: the hook point, the script's line, and
/// what went wrong.
fn describe(hook: &HookPlan, limits: &Limits, error: &mlua::Error, ran_out: bool) -> String {
    let point = hook.point;
    if ran_out {
        return format!("{point} hook ran too long: it may loop forever");
    }
    if is_memory(error) {
        return format!("{point} hook used more than {}", limits.hook_memory);
    }
    let text = message(&hook.name, error);
    let located = text
        .strip_prefix(&format!("{}:", hook.name))
        .and_then(|rest| rest.split_once(": "))
        .filter(|(line, _)| line.bytes().all(|byte| byte.is_ascii_digit()));
    let script = if hook.name == point.to_string() {
        String::new()
    } else {
        format!(" {}", hook.name)
    };
    match located {
        Some((line, rest)) => format!("{point} hook{script}, line {line}: {rest}"),
        None => format!("{point} hook{script}: {text}"),
    }
}

fn is_memory(error: &mlua::Error) -> bool {
    match error {
        mlua::Error::MemoryError(_) => true,
        mlua::Error::CallbackError { cause, .. } | mlua::Error::WithContext { cause, .. } => {
            is_memory(cause)
        }
        _ => false,
    }
}

/// The error's text, without its stack traceback. An error raised by the API
/// names no line: it is taken from the traceback, as `name:line: text`.
fn message(name: &str, error: &mlua::Error) -> String {
    match error {
        mlua::Error::CallbackError { traceback, cause } => {
            let text = message(name, cause);
            let prefix = format!("{name}:");
            let line = traceback
                .lines()
                .map(str::trim)
                .find_map(|line| line.strip_prefix(&prefix)?.split_once(':'))
                .map(|(line, _)| line);
            match line {
                Some(line) if !text.starts_with(&prefix) => format!("{prefix}{line}: {text}"),
                _ => text,
            }
        }
        mlua::Error::WithContext { cause, .. } => message(name, cause),
        mlua::Error::RuntimeError(text) | mlua::Error::SyntaxError { message: text, .. } => text
            .split("\nstack traceback")
            .next()
            .unwrap_or(text)
            .to_owned(),
        mlua::Error::ExternalError(error) => error.to_string(),
        other => other.to_string(),
    }
}
