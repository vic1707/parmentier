// SPDX-License-Identifier: 0BSD
//! The plan: what to fetch, once each, and where every file goes. Making it
//! reads local metadata only and opens no connection.
use std::{collections::BTreeMap, path::Path};

use crate::{
    error::{Location, Result, recipe},
    hash::Sha256,
    profile::Profile,
    recipe::{
        Collisions, Limits, Name, Recipe,
        op::{Extract, Folder},
        package::{ArchiveOp, File, MainKind, Package},
        path::{DirPath, FilePath, TreePath},
        source::{ArchivePath, FileSource, GithubAsset, GithubFile, HttpsUrl, LocalPath},
    },
    sys,
};

/// Everything a build does, before anything is fetched.
#[derive(Clone, Debug)]
pub struct Plan {
    pub limits: Limits,
    /// Each source once, however many packages use it.
    pub jobs: BTreeMap<JobKey, FetchJob>,
    /// The targets to build, in recipe order.
    pub targets: Vec<TargetPlan>,
}

/// A source to fetch, and the first place the recipe names it, for errors.
#[derive(Clone, Debug)]
pub struct FetchJob {
    pub source: FileSource,
    pub at: Location,
    /// Where the recipe first names the source, counting from 0.
    pub order: usize,
}

/// What makes two sources the same fetch: the source's own values, and the
/// SHA-256 the recipe gives it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum JobKey {
    Path(LocalPath, Option<Sha256>),
    Url(HttpsUrl, Sha256),
    /// Inline bytes or text, by the SHA-256 of the bytes written.
    Inline(Sha256, Option<Sha256>),
    InlineXz(Sha256, Option<Sha256>),
    Github(GithubAsset, Option<Sha256>),
    GithubFile(GithubFile, Option<Sha256>),
}

#[derive(Clone, Debug)]
pub struct TargetPlan {
    pub name: Name,
    pub profile: Profile,
    pub packages: Vec<PackagePlan>,
}

#[derive(Clone, Debug)]
pub struct PackagePlan {
    pub name: Name,
    pub at: Location,
    /// The main source first, then `files` in order.
    pub placements: Vec<Placement>,
    /// The package's policy, or the target's.
    pub collisions: Collisions,
}

/// One source placed in the tree.
#[derive(Clone, Debug)]
pub struct Placement {
    pub at: Location,
    pub job: JobKey,
    /// The one file of the archive to take.
    pub member: Option<ArchivePath>,
    pub op: Op,
}

#[derive(Clone, Debug)]
pub enum Op {
    To(FilePath),
    Unpack(DirPath),
    Extract(Extract),
    Folder(Folder),
}

impl std::fmt::Display for Op {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::To(path) => write!(formatter, "to {path}"),
            Self::Unpack(dir) => write!(formatter, "unpack {}", dir.path()),
            Self::Extract(extract) => {
                let pairs: Vec<String> = extract
                    .describe()
                    .into_iter()
                    .map(|(glob, folder)| format!("{glob} → {folder}"))
                    .collect();
                write!(formatter, "extract {}", pairs.join(", "))
            }
            Self::Folder(folder) => {
                write!(
                    formatter,
                    "folder {} → {}",
                    folder.from.as_str(),
                    folder.to.path()
                )
            }
        }
    }
}

impl Op {
    /// A canonical form, for the build identity.
    pub(crate) fn describe(&self) -> serde_json::Value {
        match self {
            Self::To(path) => serde_json::json!({"to": path.path().to_string()}),
            Self::Unpack(path) => serde_json::json!({"unpack": path.path().to_string()}),
            Self::Extract(extract) => serde_json::json!({"extract": extract.describe()}),
            Self::Folder(folder) => serde_json::json!({
                "folder": {"from": folder.from.as_str(), "to": folder.to.path().to_string()}
            }),
        }
    }
}

/// Plans `recipe`: all its targets, or only `only`. Relative paths start at `base`.
pub fn plan(recipe: &Recipe, base: &Path, only: Option<&str>) -> Result<Plan> {
    let targets: Vec<_> = match only {
        None => recipe.targets.iter().collect(),
        Some(name) => {
            let found: Vec<_> = recipe
                .targets
                .iter()
                .filter(|target| target.name.as_str() == name)
                .collect();
            if found.is_empty() {
                let names: Vec<&str> = recipe.targets.iter().map(|t| t.name.as_str()).collect();
                return Err(recipe_error(format!(
                    "the recipe has no target {name}: it has {}",
                    names.join(", ")
                )));
            }
            found
        }
    };
    let mut planner = Planner {
        base,
        jobs: BTreeMap::new(),
    };
    let mut planned = Vec::new();
    for target in targets {
        let at = target.pos.on(&Location::default()).target(&target.name);
        let mut packages = Vec::new();
        for package in &target.packages {
            let package_at = package.pos.on(&at).package(&package.name);
            packages.push(planner.package(
                package,
                target.profile,
                target.collisions,
                &package_at,
            )?);
        }
        planned.push(TargetPlan {
            name: target.name.clone(),
            profile: target.profile,
            packages,
        });
    }
    Ok(Plan {
        limits: recipe.limits,
        jobs: planner.jobs,
        targets: planned,
    })
}

fn recipe_error(message: String) -> crate::Error {
    recipe(message)
}

struct Planner<'a> {
    base: &'a Path,
    jobs: BTreeMap<JobKey, FetchJob>,
}

impl Planner<'_> {
    fn package(
        &mut self,
        package: &Package,
        profile: Profile,
        collisions: Collisions,
        at: &Location,
    ) -> Result<PackagePlan> {
        let has_transform = package.main.as_ref().is_some_and(|main| match &main.kind {
            MainKind::Archive { transform, .. } => transform.is_some(),
            MainKind::File { file, .. } => file.transform().is_some(),
        }) || package
            .files
            .iter()
            .any(|entry| entry.file.transform().is_some());
        if package.post.is_some() || package.check.is_some() || has_transform {
            return Err(recipe(
                "hooks arrive in M2: this parmentier cannot run `post`, `check` or `transform` yet",
            )
            .at(at));
        }
        let mut placements = Vec::new();
        if let Some(main) = &package.main {
            let main_at = main.pos.on(at);
            let placement = match &main.kind {
                MainKind::Archive { source, op, .. } => {
                    let op = match op {
                        ArchiveOp::Unpack(dir) => Op::Unpack(dir.clone()),
                        ArchiveOp::Extract(extract) => Op::Extract(extract.clone()),
                        ArchiveOp::Folder(folder) => Op::Folder(folder.clone()),
                    };
                    Placement {
                        job: self.job(source.clone(), &main_at)?,
                        member: None,
                        op,
                        at: main_at,
                    }
                }
                MainKind::File { file, to } => self.file(file, to, main_at)?,
            };
            check_paths(&placement.op, profile).map_err(|e| recipe(e).at(&placement.at))?;
            placements.push(placement);
        }
        for entry in &package.files {
            let entry_at = entry.pos.on(at).file(&entry.path);
            let placement = self.file(&entry.file, &entry.path, entry_at)?;
            check_paths(&placement.op, profile).map_err(|e| recipe(e).at(&placement.at))?;
            placements.push(placement);
        }
        Ok(PackagePlan {
            name: package.name.clone(),
            at: at.clone(),
            placements,
            collisions: package.collisions.unwrap_or(collisions),
        })
    }

    fn file(&mut self, file: &File, to: &FilePath, at: Location) -> Result<Placement> {
        let (source, member) = match file {
            File::Source { source, member, .. } => (source.clone(), member.clone()),
            File::Text {
                text,
                newline,
                sha256,
                ..
            } => (
                FileSource::Inline {
                    bytes: newline.apply(text),
                    sha256: *sha256,
                },
                None,
            ),
        };
        Ok(Placement {
            job: self.job(source, &at)?,
            member,
            op: Op::To(to.clone()),
            at,
        })
    }

    /// The job fetching `source`, added once.
    fn job(&mut self, source: FileSource, at: &Location) -> Result<JobKey> {
        let (key, source) = match source {
            FileSource::Path { path, sha256 } => {
                let path = path.under(self.base);
                // Checked now, so a missing file fails before any download.
                sys::open_regular(path.as_path())
                    .map_err(|error| crate::error::read(path.as_path(), error).at(at))?;
                (
                    JobKey::Path(path.clone(), sha256),
                    FileSource::Path { path, sha256 },
                )
            }
            FileSource::Url { url, sha256 } => (
                JobKey::Url(url.clone(), sha256),
                FileSource::Url { url, sha256 },
            ),
            FileSource::Inline { bytes, sha256 } => (
                JobKey::Inline(Sha256::of(&bytes), sha256),
                FileSource::Inline { bytes, sha256 },
            ),
            FileSource::InlineXz { compressed, sha256 } => (
                JobKey::InlineXz(Sha256::of(&compressed), sha256),
                FileSource::InlineXz { compressed, sha256 },
            ),
            FileSource::Github { asset, sha256 } => (
                JobKey::Github(asset.clone(), sha256),
                FileSource::Github { asset, sha256 },
            ),
            FileSource::GithubFile { file, sha256 } => (
                JobKey::GithubFile(file.clone(), sha256),
                FileSource::GithubFile { file, sha256 },
            ),
        };
        let order = self.jobs.len();
        self.jobs.entry(key.clone()).or_insert_with(|| FetchJob {
            source,
            at: at.clone(),
            order,
        });
        Ok(key)
    }
}

/// Checks the paths a placement names against the profile.
fn check_paths(op: &Op, profile: Profile) -> Result<(), String> {
    let paths: Vec<&TreePath> = match op {
        Op::To(path) => vec![path.path()],
        Op::Unpack(dir) => vec![dir.path()],
        Op::Extract(extract) => extract.folders().map(DirPath::path).collect(),
        Op::Folder(folder) => vec![folder.to.path()],
    };
    paths.into_iter().try_for_each(|path| profile.check(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recipe(packages: &str) -> Recipe {
        let indented: String = packages
            .lines()
            .map(|line| format!("      {line}\n"))
            .collect();
        Recipe::parse(&format!(
            "parmentier: 1\ntargets:\n  sd:\n    profile: fat32\n    packages:\n{indented}"
        ))
        .unwrap()
    }

    #[test]
    fn shares_one_job_between_packages() {
        let recipe = recipe("a: {inline: aGk=, to: /a}\nb: {inline: aGk=, to: /b}");
        let plan = plan(&recipe, Path::new("."), None).unwrap();
        assert_eq!(plan.jobs.len(), 1);
        assert_eq!(plan.targets[0].packages.len(), 2);
    }

    #[test]
    fn refuses_hooks_until_m2() {
        let recipe = recipe("a: {inline: aGk=, to: /a, post: 'x'}");
        let error = plan(&recipe, Path::new("."), None).unwrap_err().to_string();
        assert!(error.contains("hooks arrive in M2"), "{error}");
        assert!(error.starts_with("sd › a"), "{error}");
    }

    #[test]
    fn refuses_a_missing_local_file() {
        let recipe = recipe("a: {path: missing.zip, unpack: /}");
        let error = plan(&recipe, Path::new("/nonexistent"), None)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("cannot read /nonexistent/missing.zip"),
            "{error}"
        );
    }

    #[test]
    fn checks_recipe_paths_against_the_profile() {
        let recipe = recipe("a: {inline: aGk=, to: '/a:b'}");
        let error = plan(&recipe, Path::new("."), None).unwrap_err().to_string();
        assert!(error.contains("FAT32 cannot store"), "{error}");
    }

    #[test]
    fn plans_one_target_when_asked() {
        let recipe = recipe("a: {inline: aGk=, to: /a}");
        assert!(plan(&recipe, Path::new("."), Some("usb")).is_err());
        assert_eq!(
            plan(&recipe, Path::new("."), Some("sd"))
                .unwrap()
                .targets
                .len(),
            1
        );
    }
}
