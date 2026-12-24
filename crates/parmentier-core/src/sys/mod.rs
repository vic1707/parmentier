// SPDX-License-Identifier: 0BSD
//! What differs by operating system: Unix (Linux and macOS) and Windows offer
//! the same functions.
#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use self::unix::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use self::windows::*;

#[cfg(not(any(unix, windows)))]
compile_error!("parmentier supports Linux, macOS and Windows");
