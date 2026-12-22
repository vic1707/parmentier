// SPDX-License-Identifier: 0BSD
//! `parm`: builds directory trees, such as SD cards, from declarative,
//! hash-pinned recipes.
use std::process::ExitCode;

fn main() -> ExitCode {
    parmentier::main::<()>("parm", env!("CARGO_PKG_VERSION"))
}
