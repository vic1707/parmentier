// SPDX-License-Identifier: 0BSD
//! How an archive's files are placed: `extract` and `folder`.
use std::{borrow::Cow, collections::BTreeMap};

use globset::{GlobBuilder, GlobMatcher};
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::Deserialize;

use super::path::{DirPath, TreePath};

/// Which archive files go where. Each key is a glob over paths inside the
/// archive; each value a folder. A matching file loses the folders the glob
/// names before its `**` (or all of them without one) and keeps the rest.
#[derive(Clone, Debug, Deserialize)]
#[serde(try_from = "BTreeMap<String, DirPath>")]
pub struct Extract(Vec<Pair>);

#[derive(Clone, Debug)]
struct Pair {
    glob: String,
    matcher: GlobMatcher,
    /// How many leading folders of a matching path are dropped.
    strip: usize,
    folder: DirPath,
}

fn compile(glob: &str) -> Result<GlobMatcher, String> {
    Ok(GlobBuilder::new(glob)
        .literal_separator(true)
        .build()
        .map_err(|error| format!("invalid glob {glob:?}: {error}"))?
        .compile_matcher())
}

impl TryFrom<BTreeMap<String, DirPath>> for Extract {
    type Error = String;

    fn try_from(pairs: BTreeMap<String, DirPath>) -> Result<Self, String> {
        if pairs.is_empty() {
            return Err("extract needs at least one glob".to_owned());
        }
        let pairs = pairs.into_iter().map(|(glob, folder)| {
            if glob.starts_with('/') {
                return Err(format!("{glob:?}: an archive's paths have no leading /"));
            }
            let matcher = compile(&glob)?;
            let parts: Vec<&str> = glob.split('/').collect();
            // The folders before `**`; without one, every folder before the file name.
            let strip = parts
                .iter()
                .position(|part| *part == "**")
                .unwrap_or(parts.len() - 1);
            Ok(Pair {
                glob,
                matcher,
                strip,
                folder,
            })
        });
        Ok(Self(pairs.collect::<Result<_, String>>()?))
    }
}

/// Where one archive path goes.
pub enum Extracted {
    /// No glob matches it.
    Skipped,
    /// The `index`th glob matches it, and it goes to `path`.
    Placed { index: usize, path: TreePath },
}

impl Extract {
    /// Where `name`, a path inside the archive, goes.
    pub fn place(&self, name: &TreePath) -> Result<Extracted, String> {
        let text = name.names().join("/");
        let matching: Vec<usize> = (0..self.0.len())
            .filter(|&index| self.0[index].matcher.is_match(&text))
            .collect();
        let index = match matching.as_slice() {
            [] => return Ok(Extracted::Skipped),
            [index] => *index,
            [first, second, ..] => {
                return Err(format!(
                    "{text} matches both {:?} and {:?}",
                    self.0[*first].glob, self.0[*second].glob
                ));
            }
        };
        let pair = &self.0[index];
        Ok(Extracted::Placed {
            index,
            path: pair.folder.path().join(&name.skip(pair.strip)),
        })
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The folders files are placed in.
    pub fn folders(&self) -> impl Iterator<Item = &DirPath> {
        self.0.iter().map(|pair| &pair.folder)
    }

    /// A canonical form, for the build identity.
    pub fn describe(&self) -> Vec<(String, String)> {
        self.0
            .iter()
            .map(|pair| (pair.glob.clone(), pair.folder.path().to_string()))
            .collect()
    }

    pub fn glob(&self, index: usize) -> &str {
        &self.0[index].glob
    }
}

impl JsonSchema for Extract {
    fn schema_name() -> Cow<'static, str> {
        "Extract".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let folder = generator.subschema_for::<DirPath>();
        json_schema!({
            "description": "Globs over the archive's paths (*, **, ?, [...], {a,b}; * stops at /), each to a folder. A matching file loses the folders its glob names before ** (or all of them without one). Files no glob matches are left out; a glob matching nothing, or a file matching two, is an error.",
            "type": "object",
            "minProperties": 1,
            "propertyNames": {"not": {"pattern": "^/"}},
            "additionalProperties": folder
        })
    }
}

/// One folder of an archive, chosen by a glob, whose contents go to `to`.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Folder {
    /// A glob over the archive's folders that must match exactly one, such as
    /// "*/apps/project+".
    pub from: FolderGlob,
    /// The folder its contents go to.
    pub to: DirPath,
}

/// A glob over an archive's folders.
#[derive(Clone, Debug, Deserialize)]
#[serde(try_from = "String")]
pub struct FolderGlob {
    glob: String,
    matcher: GlobMatcher,
}

impl TryFrom<String> for FolderGlob {
    type Error = String;

    fn try_from(glob: String) -> Result<Self, String> {
        let trimmed = glob.strip_suffix('/').unwrap_or(&glob);
        if trimmed.is_empty() || trimmed.starts_with('/') {
            return Err(format!(
                "folder {glob:?} must name a folder inside the archive, without a leading /"
            ));
        }
        Ok(Self {
            matcher: compile(trimmed)?,
            glob: trimmed.to_owned(),
        })
    }
}

impl FolderGlob {
    pub fn as_str(&self) -> &str {
        &self.glob
    }

    pub fn is_match(&self, folder: &TreePath) -> bool {
        self.matcher.is_match(folder.names().join("/"))
    }
}

impl JsonSchema for FolderGlob {
    fn schema_name() -> Cow<'static, str> {
        "FolderGlob".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "A glob over the archive's folders (* stops at /) that must match exactly one.",
            "type": "string",
            "minLength": 1,
            "not": {"pattern": "^/"}
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extract(pairs: &[(&str, &str)]) -> Extract {
        let map: BTreeMap<String, DirPath> = pairs
            .iter()
            .map(|(glob, dir)| {
                (
                    (*glob).to_owned(),
                    DirPath::try_from((*dir).to_owned()).unwrap(),
                )
            })
            .collect();
        Extract::try_from(map).unwrap()
    }

    fn placed(extract: &Extract, name: &str) -> Option<String> {
        match extract
            .place(&TreePath::parse_member(name).unwrap())
            .unwrap()
        {
            Extracted::Skipped => None,
            Extracted::Placed { path, .. } => Some(path.to_string()),
        }
    }

    #[test]
    fn drops_the_folders_before_the_double_star() {
        let e = extract(&[("*/data/**", "/data/"), ("*.bin", "/payloads")]);
        assert_eq!(placed(&e, "pkg-1.0/data/x/y").as_deref(), Some("/data/x/y"));
        assert_eq!(placed(&e, "a.bin").as_deref(), Some("/payloads/a.bin"));
        assert_eq!(placed(&e, "dir/a.bin"), None);
        assert_eq!(placed(&e, "other"), None);
    }

    #[test]
    fn a_file_matching_two_globs_is_an_error() {
        let e = extract(&[("a/**", "/x"), ("**/b", "/y")]);
        assert!(e.place(&TreePath::parse_member("a/b").unwrap()).is_err());
    }
}
