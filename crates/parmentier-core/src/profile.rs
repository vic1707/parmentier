// SPDX-License-Identifier: 0BSD
//! Filesystem profiles: the path rules and size limits of the filesystem a
//! tree is for.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use crate::recipe::path::TreePath;

/// The filesystem a tree is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Profile {
    /// FAT32: case ignored, no file of 4 GiB or more, DOS's characters and names refused.
    Fat32,
    /// exFAT: case ignored, DOS's characters and names refused, no practical size limit.
    Exfat,
    /// A POSIX filesystem: case kept, any name but `/` and NUL.
    Posix,
}

impl std::fmt::Display for Profile {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Fat32 => "fat32",
            Self::Exfat => "exfat",
            Self::Posix => "posix",
        })
    }
}

/// The largest file FAT32 holds.
const FAT32_FILE_LIMIT: u64 = u32::MAX as u64;

/// Names DOS reserves, with or without an extension.
const RESERVED: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

impl Profile {
    /// Whether the filesystem ignores case.
    pub(crate) fn is_fat(self) -> bool {
        matches!(self, Self::Fat32 | Self::Exfat)
    }

    /// The key under which two paths are the same file: in NFC and ignoring
    /// case on FAT, byte for byte on POSIX.
    pub fn fold(self, path: &TreePath) -> String {
        self.fold_text(&path.to_string())
    }

    /// [`Self::fold`] for a path a card spells, which may be no tree path.
    pub(crate) fn fold_text(self, text: &str) -> String {
        if self.is_fat() {
            text.nfc().collect::<String>().to_lowercase()
        } else {
            text.to_owned()
        }
    }

    /// Refuses a path the filesystem cannot hold.
    pub fn check(self, path: &TreePath) -> Result<(), String> {
        for name in path.names() {
            self.check_name(name)
                .map_err(|reason| format!("{path}: {reason}"))?;
        }
        Ok(())
    }

    fn check_name(self, name: &str) -> Result<(), String> {
        if !self.is_fat() {
            if name.len() > 255 {
                return Err(format!("{name:?} is longer than 255 bytes"));
            }
            return Ok(());
        }
        if let Some(bad) = name
            .chars()
            .find(|c| c.is_control() || "\"*:<>?\\|".contains(*c))
        {
            return Err(format!(
                "{name:?} holds {bad:?}, which {} cannot store",
                self.label()
            ));
        }
        if name.ends_with('.') || name.ends_with(' ') {
            return Err(format!(
                "{name:?} ends with a dot or a space, which {} drops",
                self.label()
            ));
        }
        let stem = name
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        if RESERVED.contains(&stem.as_str()) {
            return Err(format!("{name:?} is a name DOS reserves"));
        }
        if name.encode_utf16().count() > 255 {
            return Err(format!("{name:?} is longer than 255 characters"));
        }
        Ok(())
    }

    /// Refuses a file larger than the filesystem holds.
    pub fn check_size(self, path: &TreePath, size: u64) -> Result<(), String> {
        if self == Self::Fat32 && size > FAT32_FILE_LIMIT {
            return Err(format!("{path} is 4 GiB or larger: FAT32 cannot hold it"));
        }
        Ok(())
    }

    fn label(self) -> &'static str {
        match self {
            Self::Fat32 => "FAT32",
            Self::Exfat => "exFAT",
            Self::Posix => "POSIX",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(text: &str) -> TreePath {
        TreePath::parse(text).unwrap()
    }

    #[test]
    fn fat_ignores_case_and_normalization() {
        let composed = path("/Café/A.txt");
        let decomposed = path("/cafe\u{301}/a.TXT");
        assert_eq!(
            Profile::Fat32.fold(&composed),
            Profile::Fat32.fold(&decomposed)
        );
        assert_ne!(
            Profile::Posix.fold(&composed),
            Profile::Posix.fold(&decomposed)
        );
    }

    #[test]
    fn fat_refuses_what_dos_cannot_store() {
        for bad in [
            "/a:b",
            "/con",
            "/CON.txt",
            "/lpt1.log",
            "/trailing.",
            "/space ",
            "/q?",
        ] {
            assert!(Profile::Fat32.check(&path(bad)).is_err(), "{bad}");
            assert!(Profile::Exfat.check(&path(bad)).is_err(), "{bad}");
            assert!(Profile::Posix.check(&path(bad)).is_ok(), "{bad}");
        }
        assert!(Profile::Fat32.check(&path("/console/a.txt")).is_ok());
    }

    #[test]
    fn only_fat32_has_a_size_limit() {
        let big = 4 << 30;
        assert!(Profile::Fat32.check_size(&path("/a"), big).is_err());
        assert!(Profile::Fat32.check_size(&path("/a"), big - 1).is_ok());
        assert!(Profile::Exfat.check_size(&path("/a"), big).is_ok());
    }
}
