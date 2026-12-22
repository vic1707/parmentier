// SPDX-License-Identifier: 0BSD
//! What a hook can and cannot reach.
use nnn::NNNewType as _;

use super::sandbox::run;
use crate::{
    hash::Sha256,
    plan::{HookPlan, Point},
    recipe::{ByteSize, Limits},
};

pub(super) fn hook(point: Point, script: &str) -> HookPlan {
    HookPlan {
        point,
        name: point.to_string(),
        identity: Sha256::of(script.as_bytes()),
        script: script.into(),
    }
}

pub(super) fn small_limits() -> Limits {
    Limits {
        hook_memory: ByteSize::try_new(8 << 20).unwrap(),
        hook_ticks: 1_000_000,
        ..Limits::default()
    }
}

/// Runs `script` with nothing installed, returning what it returns, as text.
fn script(script: &str) -> Result<String, String> {
    run(
        &hook(Point::Post, script),
        Sha256::of(b"seed"),
        &small_limits(),
        |_, _, script| {
            script
                .call::<mlua::Value>(())
                .map(|value| format!("{value:?}"))
        },
    )
}

#[test]
fn only_the_allowed_libraries_are_there() {
    for name in [
        "io",
        "os",
        "debug",
        "coroutine",
        "loadstring",
        "load",
        "require",
        "getfenv",
        "setfenv",
        "collectgarbage",
        "gcinfo",
        "newproxy",
        "print",
        "dofile",
        "loadfile",
        "package",
        "math.randomseed",
    ] {
        let found = script(&format!("return {name} == nil")).unwrap();
        assert_eq!(found, "Boolean(true)", "{name} is reachable");
    }
    for name in [
        "string.rep",
        "table.sort",
        "math.floor",
        "utf8.char",
        "buffer.create",
        "bit32.band",
    ] {
        let found = script(&format!("return {name} ~= nil")).unwrap();
        assert_eq!(found, "Boolean(true)", "{name} is missing");
    }
}

#[test]
fn calling_a_removed_function_fails() {
    for call in [
        "io.open('/etc/passwd')",
        "os.execute('true')",
        "debug.getinfo(1)",
        "coroutine.create(function() end)",
        "loadstring('return 1')",
        "require('x')",
        "getfenv(1)",
    ] {
        let error = script(call).unwrap_err();
        assert!(
            error.starts_with("post hook, line 1: attempt to"),
            "{call}: {error}"
        );
    }
}

#[test]
fn an_endless_loop_stops() {
    let error = script("while true do end").unwrap_err();
    assert_eq!(error, "post hook ran too long: it may loop forever");
    let error = script("local function f() return f() + 1 end f()").unwrap_err();
    assert!(error.contains("post hook"), "{error}");
}

#[test]
fn memory_is_limited() {
    let error = script("local t = {} for i = 1, 1e9 do t[i] = i end").unwrap_err();
    assert_eq!(error, "post hook used more than 8 MiB");
    let error = script("local s = string.rep('x', 2^30)").unwrap_err();
    assert_eq!(error, "post hook used more than 8 MiB");
}

#[test]
fn globals_and_libraries_are_read_only() {
    let error = script("string.rep = nil").unwrap_err();
    assert!(error.contains("readonly"), "{error}");
    let error = script("math.pi = 3").unwrap_err();
    assert!(error.contains("readonly"), "{error}");
    // A global set by one run is not seen by the next.
    assert_eq!(script("shared = 1 return shared").unwrap(), "Integer(1)");
    assert_eq!(script("return shared").unwrap(), "Nil");
}

#[test]
fn random_numbers_follow_the_seed() {
    let numbers = "return math.random(1000000) .. ',' .. math.random(1000000)";
    let first = script(numbers).unwrap();
    assert_eq!(first, script(numbers).unwrap());
    let other = run(
        &hook(Point::Post, numbers),
        Sha256::of(b"another seed"),
        &small_limits(),
        |_, _, script| script.call::<String>(()),
    )
    .unwrap();
    assert_ne!(first, format!("String({other:?})"));
}

#[test]
fn errors_name_the_line() {
    let error = script("\n\nerror('boom')").unwrap_err();
    assert_eq!(error, "post hook, line 3: boom");
    let error = script("error('boom', 0)").unwrap_err();
    assert_eq!(error, "post hook: boom");
    let error = script("x = = 1").unwrap_err();
    assert!(error.starts_with("post hook, line 1: "), "{error}");
}

#[test]
fn json_and_yaml_encode_with_sorted_keys() {
    let encoded =
        script("return json.encode({b = 1, a = {d = true, c = 'x'}, l = {1, 2}})").unwrap();
    assert_eq!(
        encoded,
        r#"String("{\n  \"a\": {\n    \"c\": \"x\",\n    \"d\": true\n  },\n  \"b\": 1,\n  \"l\": [\n    1,\n    2\n  ]\n}\n")"#
    );
    let round =
        script("local t = json.decode('{\"x\": [1, {\"y\": null}]}') return json.encode(t)")
            .unwrap();
    assert!(round.contains(r#"\"y\": null"#), "{round}");
    let yaml = script("return yaml.encode(yaml.decode('b: 1\\na: [x, y]\\n'))").unwrap();
    assert_eq!(yaml, r#"String("a:\n- x\n- \"y\"\nb: 1\n")"#);
    let error = script("return yaml.decode('a: [')").unwrap_err();
    assert!(error.starts_with("post hook, line 1: not YAML"), "{error}");
}

#[test]
fn ini_keeps_the_order_it_read_and_sorts_new_keys() {
    let edit = "\
        local boot = ini.decode('; boot menu\\n[config]\\nautoboot=0\\nbootwait = 3\\n\\n[CFW]\\npayload=a.bin\\n') \
        boot.config.autoboot = 1 \
        boot.config.bootwait = nil \
        boot.config.backlight = 100 \
        boot.Stock = {emummc_force_disable = '1', fss0 = 'x'} \
        return ini.encode(boot)";
    assert_eq!(
        script(edit).unwrap(),
        r#"String("[config]\nautoboot=1\nbacklight=100\n\n[CFW]\npayload=a.bin\n\n[Stock]\nemummc_force_disable=1\nfss0=x\n")"#
    );
    let error = script("ini.decode('[a]\\nx=1\\nx=2')").unwrap_err();
    assert_eq!(error, "post hook, line 1: line 3: [a] sets x twice");
    let error = script("ini.decode('just text')").unwrap_err();
    assert!(error.contains("is not a [section]"), "{error}");
}

#[test]
fn sha256_is_hex() {
    assert_eq!(
        script("return sha256('abc')").unwrap(),
        r#"String("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")"#
    );
}

#[test]
fn a_hekate_ini_comes_back_as_it_was() {
    let ini = "[config]\nupdater2p=1\n\n[Atmosphere PKG3 emuMMC]\npkg3=atmosphere/package3\n\
               kip1=atmosphere/kips/*\nemummcforce=1\nicon=bootloader/res/emu_boot.bmp\n\n\
               [Stock sysMMC]\npkg3=atmosphere/package3\nemummc_force_disable=1\nstock=1\n\
               icon=bootloader/res/stock_boot.bmp\n";
    let result = run(
        &hook(Point::Post, "return ini.encode(ini.decode(...))"),
        Sha256::of(b"seed"),
        &small_limits(),
        |lua, _, script| script.call::<String>(lua.create_string(ini)?),
    )
    .unwrap();
    assert_eq!(result, ini);
}
