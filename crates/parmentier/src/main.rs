// SPDX-License-Identifier: 0BSD
//! `parm`: builds directory trees, such as SD cards, from declarative,
//! hash-pinned recipes.
mod cli;

use std::process::ExitCode;

use clap::Parser;

fn main() -> ExitCode {
    let cli = cli::Cli::parse();
    match cli.run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            match error.downcast_ref::<cli::Shown>() {
                Some(shown) => eprintln!("{shown}"),
                None => eprintln!("error: {error:#}"),
            }
            ExitCode::FAILURE
        }
    }
}
