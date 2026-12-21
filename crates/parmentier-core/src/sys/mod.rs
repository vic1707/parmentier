// SPDX-License-Identifier: 0BSD
//! What differs by operating system. Only Unix (Linux and macOS) for now; a
//! `windows.rs` beside `unix.rs` would offer the same functions.
#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use self::unix::*;

#[cfg(not(unix))]
compile_error!("parmentier supports Linux and macOS for now");
