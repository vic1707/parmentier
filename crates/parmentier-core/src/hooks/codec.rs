// SPDX-License-Identifier: 0BSD
//! `json`, `yaml` and `ini`: decode text into tables, encode tables into
//! text. Encoders sort keys, so the same table always gives the same text.
use mlua::{Lua, LuaSerdeExt as _, Table, Value};
use serde_json::Value as Json;

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let globals = lua.globals();
    let json = lua.create_table()?;
    json.set(
        "encode",
        lua.create_function(|lua, value: Value| {
            let mut text = serde_json::to_string_pretty(&sorted(lua.from_value(value)?))
                .map_err(mlua::Error::runtime)?;
            text.push('\n');
            Ok(text)
        })?,
    )?;
    json.set(
        "decode",
        lua.create_function(|lua, text: mlua::LuaString| {
            let json: Json = serde_json::from_slice(&text.as_bytes())
                .map_err(|error| mlua::Error::runtime(format!("not JSON: {error}")))?;
            lua.to_value(&json)
        })?,
    )?;
    let yaml = lua.create_table()?;
    yaml.set(
        "encode",
        lua.create_function(|lua, value: Value| {
            let json: Json = lua.from_value(value)?;
            serde_saphyr::to_string(&sorted(json)).map_err(mlua::Error::runtime)
        })?,
    )?;
    yaml.set(
        "decode",
        lua.create_function(|lua, text: String| {
            let json: Json = serde_saphyr::from_str_with_options(&text, crate::yaml::options())
                .map_err(|error| mlua::Error::runtime(format!("not YAML: {error}")))?;
            lua.to_value(&json)
        })?,
    )?;
    let ini = lua.create_table()?;
    ini.set(
        "encode",
        lua.create_function(|_, table: Table| encode_ini(&table))?,
    )?;
    ini.set(
        "decode",
        lua.create_function(|lua, text: String| {
            let sections = decode_ini(&text).map_err(mlua::Error::runtime)?;
            to_lua(lua, sections)
        })?,
    )?;
    for (name, table) in [("json", json), ("yaml", yaml), ("ini", ini)] {
        table.set_readonly(true);
        globals.set(name, table)?;
    }
    Ok(())
}

/// `json` with every object's keys sorted.
fn sorted(json: Json) -> Json {
    match json {
        Json::Object(object) => {
            let mut object: serde_json::Map<String, Json> = object
                .into_iter()
                .map(|(key, value)| (key, sorted(value)))
                .collect();
            object.sort_keys();
            Json::Object(object)
        }
        Json::Array(items) => Json::Array(items.into_iter().map(sorted).collect()),
        other => other,
    }
}

/// An INI file: its sections in order, each with its keys in order. Keys
/// before the first section are in the section named "".
type Sections = Vec<(String, Vec<(String, String)>)>;

/// The metatable field that keeps the order of the decoded keys.
const ORDER: &str = "__order";

fn decode_ini(text: &str) -> Result<Sections, String> {
    let mut sections: Sections = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        let number = number + 1;
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            let name = name.trim();
            if sections.iter().any(|(other, _)| other == name) {
                return Err(format!("line {number}: [{name}] is there twice"));
            }
            sections.push((name.to_owned(), Vec::new()));
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!(
                "line {number}: {line:?} is not a [section], a key=value or a comment"
            ));
        };
        if sections.is_empty() {
            sections.push((String::new(), Vec::new()));
        }
        let (section, keys) = sections.last_mut().ok_or("no section")?;
        let key = key.trim();
        if keys.iter().any(|(other, _)| other == key) {
            return Err(format!("line {number}: [{section}] sets {key} twice"));
        }
        keys.push((key.to_owned(), value.trim().to_owned()));
    }
    Ok(sections)
}

/// The sections as a table of tables, each remembering its keys' order.
fn to_lua(lua: &Lua, sections: Sections) -> mlua::Result<Table> {
    let root = lua.create_table()?;
    let mut names = Vec::new();
    for (name, keys) in sections {
        let section = lua.create_table()?;
        let mut order = Vec::new();
        for (key, value) in keys {
            section.set(key.as_str(), value)?;
            order.push(key);
        }
        section.set_metatable(Some(lua.create_table_from([(ORDER, order)])?))?;
        root.set(name.as_str(), section)?;
        names.push(name);
    }
    root.set_metatable(Some(lua.create_table_from([(ORDER, names)])?))?;
    Ok(root)
}

/// The table's string keys: those it was decoded with, in order, then new
/// ones, sorted.
fn keys(table: &Table) -> mlua::Result<Vec<String>> {
    let mut found = Vec::new();
    for pair in table.pairs::<Value, Value>() {
        match pair?.0 {
            Value::String(key) => found.push(key.to_str()?.to_owned()),
            other => {
                return Err(mlua::Error::runtime(format!(
                    "INI keys are strings, not {}",
                    other.type_name()
                )));
            }
        }
    }
    found.sort();
    let order: Vec<String> = match table.metatable() {
        Some(meta) => meta.get::<Option<Vec<String>>>(ORDER)?.unwrap_or_default(),
        None => Vec::new(),
    };
    let mut keys: Vec<String> = order
        .into_iter()
        .filter(|key| found.binary_search(key).is_ok())
        .collect();
    let new: Vec<String> = found
        .into_iter()
        .filter(|key| !keys.contains(key))
        .collect();
    keys.extend(new);
    Ok(keys)
}

fn encode_ini(root: &Table) -> mlua::Result<String> {
    let mut text = String::new();
    let mut names = keys(root)?;
    // Keys outside any section come first.
    if let Some(index) = names.iter().position(String::is_empty) {
        let name = names.remove(index);
        names.insert(0, name);
    }
    for name in names {
        let section: Table = root
            .get(name.as_str())
            .map_err(|_| mlua::Error::runtime(format!("INI section {name:?} must be a table")))?;
        if !text.is_empty() {
            text.push('\n');
        }
        if !name.is_empty() {
            text.push_str(&format!("[{name}]\n"));
        }
        for key in keys(&section)? {
            let value = match section.get::<Value>(key.as_str())? {
                Value::String(value) => value.to_str()?.to_owned(),
                value @ (Value::Integer(_) | Value::Number(_) | Value::Boolean(_)) => {
                    value.to_string()?
                }
                other => {
                    return Err(mlua::Error::runtime(format!(
                        "[{name}] {key} is a {}: INI values are strings, numbers or booleans",
                        other.type_name()
                    )));
                }
            };
            text.push_str(&format!("{key}={value}\n"));
        }
    }
    Ok(text)
}
