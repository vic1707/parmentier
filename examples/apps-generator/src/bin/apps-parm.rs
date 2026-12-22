// SPDX-License-Identifier: 0BSD
//! `apps-parm`: parmentier's command, with the `apps` key.
use std::process::ExitCode;

use apps_generator::Apps;

fn main() -> ExitCode {
    parmentier::main::<(Apps,)>("apps-parm", env!("CARGO_PKG_VERSION"))
}
