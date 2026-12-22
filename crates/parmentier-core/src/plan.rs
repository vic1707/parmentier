// SPDX-License-Identifier: 0BSD
//! The plan: what to fetch, once each, and where every file goes. Making it
//! reads local metadata only and opens no connection.
use std::{
    collections::BTreeMap,
    fmt,
    io::Read as _,
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::{
    error::{Location, Result, recipe},
    hash::Sha256,
    profile::Profile,
    recipe::{
        Collisions, Limits, Name, Recipe,
        hook::Hook,
        op::{Extract, Folder},
        package::{self, Main, Package, Source},
        path::{DirPath, FilePath, TreePath},
        source::{ArchivePath, GithubAsset, GithubFile, HttpsUrl, LocalPath},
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

/// The first place the recipe names a source, for errors.
#[derive(Clone, Debug)]
pub struct FetchJob {
    pub at: Location,
    /// Where the recipe first names the source, counting from 0.
    pub order: usize,
}

/// A source to fetch: what it names, and the SHA-256 the recipe gives it.
/// Equal keys are fetched once.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum JobKey {
    /// A local file, its path resolved against the recipe's folder.
    Path(PathBuf, Option<Sha256>),
    Url(HttpsUrl, Sha256),
    /// Bytes the recipe holds: `inline` text, or `inline_b64`.
    Bytes(Vec<u8>),
    /// xz-compressed bytes the recipe holds: `inline_xz`.
    Xz(Vec<u8>),
    Github(GithubAsset, Option<Sha256>),
    GithubFile(GithubFile, Option<Sha256>),
}

/// The source as the recipe names it, for notices and `parm check`.
impl fmt::Display for JobKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Path(path, _) => write!(formatter, "path {}", path.display()),
            Self::Url(url, _) => write!(formatter, "url {url}"),
            Self::Bytes(bytes) => write!(formatter, "inline, {} bytes", bytes.len()),
            Self::Xz(compressed) => write!(formatter, "inline_xz, {} bytes", compressed.len()),
            Self::Github(asset, _) => write!(formatter, "{asset}"),
            Self::GithubFile(file, _) => write!(formatter, "{file}"),
        }
    }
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
    /// Run once every package is placed.
    pub post: Option<HookPlan>,
    /// Run last, read-only.
    pub check: Option<HookPlan>,
}

/// Where a hook runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, derive_more::Display)]
pub enum Point {
    #[display("transform")]
    Transform,
    #[display("post")]
    Post,
    #[display("check")]
    Check,
}

/// A hook, its script read.
#[derive(Clone, Debug)]
pub struct HookPlan {
    pub point: Point,
    /// The script's name in its errors: the hook point, or the file's path.
    pub name: String,
    pub script: Arc<str>,
    /// The script's SHA-256, part of the build identity.
    pub identity: Sha256,
}

/// One source placed in the tree.
#[derive(Clone, Debug)]
pub struct Placement {
    pub at: Location,
    pub job: JobKey,
    /// The one file of the archive to take.
    pub member: Option<ArchivePath>,
    pub op: Op,
    /// Run on the bytes, or on the archive's listing, before placing.
    pub transform: Option<HookPlan>,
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
            Self::Unpack(dir) => write!(formatter, "unpack {}", dir),
            Self::Extract(extract) => {
                let pairs: Vec<String> = extract
                    .describe()
                    .into_iter()
                    .map(|(glob, folder)| format!("{glob} → {folder}"))
                    .collect();
                write!(formatter, "extract {}", pairs.join(", "))
            }
            Self::Folder(folder) => {
                write!(formatter, "folder {} → {}", folder.from, folder.to)
            }
        }
    }
}

impl Op {
    /// A canonical form, for the build identity.
    pub(crate) fn describe(&self) -> serde_json::Value {
        match self {
            Self::To(path) => serde_json::json!({"to": path.to_string()}),
            Self::Unpack(path) => serde_json::json!({"unpack": path.to_string()}),
            Self::Extract(extract) => serde_json::json!({"extract": extract.describe()}),
            Self::Folder(folder) => serde_json::json!({
                "folder": {"from": folder.from.as_str(), "to": folder.to.to_string()}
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
                .filter(|target| target.key.as_str() == name)
                .collect();
            if found.is_empty() {
                let names: Vec<&str> = recipe.targets.iter().map(|t| t.key.as_str()).collect();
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
        let at = target.pos.on(&Location::default()).target(&target.key);
        let mut packages = Vec::new();
        for package in target.value.packages.iter() {
            let package_at = package.pos.on(&at).package(&package.key);
            packages.push(planner.package(
                &package.key,
                &package.value,
                target.value.profile,
                target.value.collisions,
                &package_at,
            )?);
        }
        planned.push(TargetPlan {
            name: target.key.clone(),
            profile: target.value.profile,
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
        name: &Name,
        package: &Package,
        profile: Profile,
        collisions: Collisions,
        at: &Location,
    ) -> Result<PackagePlan> {
        let files = package.files.iter().flat_map(|files| files.iter());
        let mut placements = Vec::new();
        if let Some(main) = &package.main.0 {
            placements.push(self.main(main, at.clone())?);
        }
        for entry in files {
            let entry_at = entry.pos.on(at).file(&entry.key);
            placements.push(self.file(&entry.value.0, &entry.key, entry_at)?);
        }
        for placement in &placements {
            check_paths(&placement.op, profile).map_err(|e| recipe(e).at(&placement.at))?;
        }
        Ok(PackagePlan {
            name: name.clone(),
            at: at.clone(),
            placements,
            collisions: package.collisions.unwrap_or(collisions),
            post: self.hook(package.post.as_ref(), Point::Post, at)?,
            check: self.hook(package.check.as_ref(), Point::Check, at)?,
        })
    }

    /// Reads a hook's script: its text, or its file.
    fn hook(&self, hook: Option<&Hook>, point: Point, at: &Location) -> Result<Option<HookPlan>> {
        let (name, script) = match hook {
            None => return Ok(None),
            Some(Hook::Text(script)) => (point.to_string(), script.to_string()),
            Some(Hook::File(file)) => {
                let path = self.base.join(file.path.as_path());
                let mut script = String::new();
                sys::open_regular(&path)
                    .and_then(|(mut file, _)| file.read_to_string(&mut script))
                    .map_err(|error| crate::error::read(&path, error).at(at))?;
                (file.path.as_path().display().to_string(), script)
            }
        };
        Ok(Some(HookPlan {
            point,
            name,
            identity: Sha256::of(script.as_bytes()),
            script: script.into(),
        }))
    }

    /// The main source, placed as its placement says.
    fn main(&mut self, main: &Main, at: Location) -> Result<Placement> {
        let (job, placement) = match main {
            Main::Path {
                path,
                sha256,
                placement,
                ..
            } => (self.path(path, *sha256, &at)?, placement),
            Main::Url {
                url,
                sha256,
                placement,
                ..
            } => (JobKey::Url(url.clone(), *sha256), placement),
            Main::Inline {
                inline,
                newline,
                to,
                ..
            } => {
                return Ok(Placement {
                    job: self.add(JobKey::Bytes(newline.apply(inline)), &at),
                    member: None,
                    op: Op::To(to.clone()),
                    transform: self.hook(main.transform(), Point::Transform, &at)?,
                    at,
                });
            }
            Main::InlineB64 {
                inline_b64,
                placement,
                ..
            } => (JobKey::Bytes(inline_b64.to_vec()), placement),
            Main::InlineXz {
                inline_xz,
                placement,
                ..
            } => (JobKey::Xz(inline_xz.to_vec()), placement),
            Main::Github {
                github,
                sha256,
                placement,
                ..
            } => (JobKey::Github(github.clone(), *sha256), placement),
            Main::GithubFile {
                github_file,
                sha256,
                placement,
                ..
            } => (JobKey::GithubFile(github_file.clone(), *sha256), placement),
        };
        let (op, member) = match &placement.0 {
            package::Placement::To { to, member } => (Op::To(to.clone()), member.clone()),
            package::Placement::Unpack { unpack } => (Op::Unpack(unpack.clone()), None),
            package::Placement::Extract { extract } => (Op::Extract(extract.clone()), None),
            package::Placement::Folder { folder } => (Op::Folder(folder.clone()), None),
        };
        Ok(Placement {
            job: self.add(job, &at),
            member,
            op,
            transform: self.hook(main.transform(), Point::Transform, &at)?,
            at,
        })
    }

    /// A `files` entry, placed at `to`.
    fn file(&mut self, source: &Source, to: &FilePath, at: Location) -> Result<Placement> {
        let (job, member) = match source {
            Source::Path {
                path,
                sha256,
                member,
                ..
            } => (self.path(path, *sha256, &at)?, member),
            Source::Url {
                url,
                sha256,
                member,
                ..
            } => (JobKey::Url(url.clone(), *sha256), member),
            Source::Inline {
                inline, newline, ..
            } => (JobKey::Bytes(newline.apply(inline)), &None),
            Source::InlineB64 {
                inline_b64, member, ..
            } => (JobKey::Bytes(inline_b64.to_vec()), member),
            Source::InlineXz {
                inline_xz, member, ..
            } => (JobKey::Xz(inline_xz.to_vec()), member),
            Source::Github {
                github,
                sha256,
                member,
                ..
            } => (JobKey::Github(github.clone(), *sha256), member),
            Source::GithubFile {
                github_file,
                sha256,
                member,
                ..
            } => (JobKey::GithubFile(github_file.clone(), *sha256), member),
        };
        Ok(Placement {
            job: self.add(job, &at),
            member: member.clone(),
            op: Op::To(to.clone()),
            transform: self.hook(source.transform(), Point::Transform, &at)?,
            at,
        })
    }

    /// A local file's job, checked now so a missing file fails before any download.
    fn path(&self, path: &LocalPath, sha256: Option<Sha256>, at: &Location) -> Result<JobKey> {
        let path = self.base.join(path.as_path());
        sys::open_regular(&path).map_err(|error| crate::error::read(&path, error).at(at))?;
        Ok(JobKey::Path(path, sha256))
    }

    /// Adds `job` once, remembering where the recipe first names it.
    fn add(&mut self, job: JobKey, at: &Location) -> JobKey {
        let order = self.jobs.len();
        self.jobs.entry(job.clone()).or_insert_with(|| FetchJob {
            at: at.clone(),
            order,
        });
        job
    }
}

/// Checks the paths a placement names against the profile.
fn check_paths(op: &Op, profile: Profile) -> Result<(), String> {
    let paths: Vec<&TreePath> = match op {
        Op::To(path) => vec![&**path],
        Op::Unpack(dir) => vec![&**dir],
        Op::Extract(extract) => extract.folders().map(|dir| &**dir).collect(),
        Op::Folder(folder) => vec![&*folder.to],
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
        let recipe = recipe("a: {inline: hi, to: /a}\nb: {inline: hi, to: /b}");
        let plan = plan(&recipe, Path::new("."), None).unwrap();
        assert_eq!(plan.jobs.len(), 1);
        assert_eq!(plan.targets[0].packages.len(), 2);
    }

    #[test]
    fn reads_hook_scripts() {
        let missing = recipe("a: {inline: hi, to: /a, post: 'x()', transform: {path: t.luau}}");
        let error = plan(&missing, Path::new("/nonexistent"), None)
            .unwrap_err()
            .to_string();
        assert!(error.starts_with("sd › a"), "{error}");
        assert!(error.contains("cannot read /nonexistent/t.luau"), "{error}");
        let text = recipe("a: {inline: hi, to: /a, post: 'x()'}");
        let plan = plan(&text, Path::new("."), None).unwrap();
        let post = plan.targets[0].packages[0].post.as_ref().unwrap();
        assert_eq!((post.name.as_str(), &*post.script), ("post", "x()"));
        assert_eq!(post.identity, Sha256::of(b"x()"));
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
        let recipe = recipe("a: {inline: hi, to: '/a:b'}");
        let error = plan(&recipe, Path::new("."), None).unwrap_err().to_string();
        assert!(error.contains("FAT32 cannot store"), "{error}");
    }

    #[test]
    fn plans_one_target_when_asked() {
        let recipe = recipe("a: {inline: hi, to: /a}");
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
