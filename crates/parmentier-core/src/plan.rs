// SPDX-License-Identifier: 0BSD
//! The plan: what to fetch, once each, and where every file goes. Making it
//! reads local metadata only and opens no connection.
use nnn::NNNewType as _;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    io::Read as _,
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::{
    error::{Location, Result, recipe},
    generator::{Derive, Place},
    hash::Sha256,
    profile::Profile,
    recipe::{
        Collisions, Entries, Entry, Generated, Limits, Name, Recipe,
        hook::Hook,
        op::{Extract, Folder},
        package::{self, Archive, Main, Package, Source},
        path::{CardGlob, DirPath, FilePath, RelativePath, TreePath},
        source::{
            ArchivePath, DownloadUrl, DriveId, GithubAsset, GithubFile, GithubTree, LocalPath,
        },
    },
    sys,
    tree::Owner,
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
    /// A local folder, read as an archive.
    Folder(PathBuf),
    Url(DownloadUrl, Sha256),
    /// Bytes the recipe holds: `inline` text, or `inline_b64`.
    Bytes(Vec<u8>),
    /// xz-compressed bytes the recipe holds: `inline_xz`.
    Xz(Vec<u8>),
    Github(GithubAsset, Option<Sha256>),
    GithubFile(GithubFile, Option<Sha256>),
    GoogleDrive(DriveId, Sha256),
    /// Files of a commit, read as an archive.
    GithubTree(GithubTree),
}

/// The source as the recipe names it, for notices and `parm check`.
impl fmt::Display for JobKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Path(path, _) | Self::Folder(path) => {
                write!(formatter, "path {}", path.display())
            }
            Self::Url(url, _) => write!(formatter, "url {url}"),
            Self::Bytes(bytes) => write!(formatter, "inline, {} bytes", bytes.len()),
            Self::Xz(compressed) => write!(formatter, "inline_xz, {} bytes", compressed.len()),
            Self::Github(asset, _) => write!(formatter, "{asset}"),
            Self::GithubFile(file, _) => write!(formatter, "{file}"),
            Self::GoogleDrive(id, _) => write!(formatter, "google_drive {id}"),
            Self::GithubTree(tree) => write!(formatter, "{tree}"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct TargetPlan {
    pub name: Name,
    pub profile: Profile,
    pub packages: Vec<PackagePlan>,
    /// The card files a comparison leaves out.
    pub ignore: Vec<CardGlob>,
}

#[derive(Clone, Debug)]
pub struct PackagePlan {
    pub name: Name,
    /// The part of the target holding the package.
    pub part: Option<Name>,
    /// The package's `x-version`.
    pub version: Option<String>,
    pub at: Location,
    /// The main source first, then `files` in order.
    pub placements: Vec<Placement>,
    /// The package's policy, or the target's.
    pub collisions: Collisions,
    /// Run once every package is placed.
    pub post: Option<HookPlan>,
    /// Run last, read-only.
    pub check: Option<HookPlan>,
    /// A Generator's placement, whose `check` runs with the check hooks.
    pub place: Option<Arc<dyn Place>>,
    /// Files a Generator derives, placed after `placements`.
    pub derived: Vec<DerivedPlan>,
}

impl PackagePlan {
    /// What owns the files the package places.
    pub fn owner(&self) -> Owner {
        Owner {
            part: self.part.clone(),
            package: self.name.clone(),
        }
    }
}

/// Files a Generator derives from its inputs.
#[derive(Clone, Debug)]
pub struct DerivedPlan {
    pub at: Location,
    pub inputs: Vec<Input>,
    pub derive: Arc<dyn Derive>,
}

/// A source whose bytes a [`Derive`] reads.
#[derive(Clone, Debug)]
pub struct Input {
    pub job: JobKey,
    /// The one file of the archive to read.
    pub member: Option<ArchivePath>,
    /// Run on the bytes before they are read.
    pub transform: Option<HookPlan>,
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
    /// A Generator's own placement.
    Place(Arc<dyn Place>),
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
            Self::Place(place) => write!(formatter, "place {}", place.describe()),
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
            Self::Place(place) => serde_json::json!({"place": place.describe()}),
        }
    }
}

/// Plans `recipe`: all its targets, or only `only`. Relative paths start at `base`.
pub fn plan<G>(recipe: &Recipe<G>, base: &Path, only: Option<&str>) -> Result<Plan> {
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
        base: base.to_owned(),
        jobs: BTreeMap::new(),
    };
    let mut planned = Vec::new();
    for target in targets {
        let at = target.pos.on(&Location::default()).target(&target.key);
        let (profile, collisions) = (target.value.profile, target.value.collisions);
        let mut held = Held {
            planner: &mut planner,
            target: &target.key,
            profile,
            collisions,
        };
        let mut packages =
            held.packages(target.value.packages.as_ref(), &target.value.generated, &at)?;
        for part in target.value.parts.iter().flat_map(|parts| parts.iter()) {
            let at = part.pos.on(&at).part(&part.key);
            let planned =
                held.packages(part.value.packages.as_ref(), &part.value.generated, &at)?;
            packages.extend(planned.into_iter().map(|package| PackagePlan {
                part: Some(part.key.clone()),
                ..package
            }));
        }
        let mut names = BTreeSet::new();
        if let Some(twice) = packages.iter().find(|package| !names.insert(&package.name)) {
            return Err(recipe_error(format!(
                "two packages are named {}: a target's package names differ, its parts' too",
                twice.name
            ))
            .at(&twice.at));
        }
        planned.push(TargetPlan {
            name: target.key.clone(),
            profile,
            packages,
            ignore: target.value.ignore.clone(),
        });
    }
    Ok(Plan {
        limits: recipe.limits,
        jobs: planner.jobs,
        targets: planned,
    })
}

/// A target, while its packages and its parts' are planned.
struct Held<'a> {
    planner: &'a mut Planner,
    target: &'a Name,
    profile: Profile,
    collisions: Collisions,
}

impl Held<'_> {
    /// The packages of a target or a part, then its Generators'.
    fn packages(
        &mut self,
        packages: Option<&Entries<Name, Package>>,
        generated: &[Generated],
        at: &Location,
    ) -> Result<Vec<PackagePlan>> {
        let mut planned = Vec::new();
        for package in packages.iter().flat_map(|packages| packages.iter()) {
            let at = package.pos.on(at).package(&package.key);
            let main = package.value.main.0.as_ref();
            let main = main
                .map(|main| self.planner.main(main, at.clone()))
                .transpose()?;
            let shape = Shape {
                profile: self.profile,
                collisions: self.collisions,
                root: &DirPath::ROOT,
                place: None,
            };
            planned.push(
                self.planner
                    .package(&package.key, &package.value, main, &shape, &at)?,
            );
        }
        for generated in generated {
            let at = generated.pos.on(at).key(generated.settings.key());
            let mut cx = PlanCx {
                planner: self.planner,
                target: self.target,
                profile: self.profile,
                collisions: self.collisions,
                at: at.clone(),
            };
            planned.extend(
                generated
                    .settings
                    .plan(&mut cx)
                    .map_err(|error| error.at(&at))?,
            );
        }
        Ok(planned)
    }
}

fn recipe_error(message: String) -> crate::Error {
    recipe(message)
}

/// What a Generator may use while planning: the target, and the package
/// planner. Nothing else: no I/O.
pub struct PlanCx<'a> {
    planner: &'a mut Planner,
    target: &'a Name,
    profile: Profile,
    collisions: Collisions,
    /// The Generator's key in the recipe.
    at: Location,
}

impl PlanCx<'_> {
    pub fn target(&self) -> &Name {
        self.target
    }

    pub fn profile(&self) -> Profile {
        self.profile
    }

    /// Plans a package of files only, for settings that are not packages,
    /// such as a generated config file: each source is placed at its path.
    pub fn files(&mut self, name: &Name, files: &[(FilePath, Source)]) -> Result<PackagePlan> {
        let at = self.at.clone().package(name);
        let mut placements = Vec::new();
        for (to, source) in files {
            let file_at = at.clone().file(to);
            let placement = self.planner.file(source, to, file_at.clone())?;
            check_paths(&placement.op, self.profile).map_err(|e| recipe(e).at(&file_at))?;
            placements.push(placement);
        }
        Ok(PackagePlan {
            name: name.clone(),
            part: None,
            version: None,
            at,
            placements,
            collisions: self.collisions,
            post: None,
            check: None,
            place: None,
            derived: Vec::new(),
        })
    }

    /// Plans a package of files `derive` computes from the bytes of
    /// `inputs`, such as a memory card from save files. Each input is fetched
    /// and checked as any source is; its `member` and `transform` apply.
    pub fn derived(
        &mut self,
        name: &Name,
        inputs: &[Source],
        derive: impl Derive + 'static,
    ) -> Result<PackagePlan> {
        let at = self.at.clone().package(name);
        let inputs = inputs
            .iter()
            .map(|source| self.planner.input(source, &at))
            .collect::<Result<Vec<_>>>()?;
        Ok(PackagePlan {
            name: name.clone(),
            part: None,
            version: None,
            at: at.clone(),
            placements: Vec::new(),
            collisions: self.collisions,
            post: None,
            check: None,
            place: None,
            derived: vec![DerivedPlan {
                at,
                inputs,
                derive: Arc::new(derive),
            }],
        })
    }

    /// Plans one package of a [`Packages`](crate::recipe::Packages): `place`
    /// places its main source, and its `files` go below `root`.
    pub fn package<E>(
        &mut self,
        entry: &Entry<Name, Package<Archive, E, RelativePath>>,
        place: impl Place + 'static,
        root: &DirPath,
    ) -> Result<PackagePlan> {
        let at = entry.pos.on(&self.at).package(&entry.key);
        let place: Arc<dyn Place> = Arc::new(place);
        let main = entry.value.main.0.as_ref();
        let main = main
            .map(|archive| {
                self.planner
                    .archive(archive, Arc::clone(&place), at.clone())
            })
            .transpose()?;
        let shape = Shape {
            profile: self.profile,
            collisions: self.collisions,
            root,
            place: Some(place),
        };
        self.planner
            .package(&entry.key, &entry.value, main, &shape, &at)
    }
}

/// A `files` key: the path a file goes to, given the package's folder.
trait FileKey: fmt::Display {
    fn path(&self, root: &DirPath) -> Result<FilePath, String>;
}

impl FileKey for FilePath {
    fn path(&self, _: &DirPath) -> Result<FilePath, String> {
        Ok(self.clone())
    }
}

impl FileKey for RelativePath {
    fn path(&self, root: &DirPath) -> Result<FilePath, String> {
        FilePath::try_new(root.join(self)).map_err(|error| error.to_string())
    }
}

/// What a package's target gives it.
struct Shape<'a> {
    profile: Profile,
    collisions: Collisions,
    /// Where relative `files` keys start.
    root: &'a DirPath,
    /// A Generator's placement.
    place: Option<Arc<dyn Place>>,
}

struct Planner {
    base: PathBuf,
    jobs: BTreeMap<JobKey, FetchJob>,
}

impl Planner {
    /// A package, its main source already planned.
    fn package<M, E, F: FileKey>(
        &mut self,
        name: &Name,
        package: &Package<M, E, F>,
        main: Option<Placement>,
        shape: &Shape<'_>,
        at: &Location,
    ) -> Result<PackagePlan> {
        let mut placements: Vec<Placement> = main.into_iter().collect();
        for entry in package.files.iter().flat_map(|files| files.iter()) {
            let entry_at = entry.pos.on(at).file(&entry.key);
            let to = entry
                .key
                .path(shape.root)
                .map_err(|reason| recipe(reason).at(&entry_at))?;
            placements.push(self.file(&entry.value.0, &to, entry_at)?);
        }
        for placement in &placements {
            check_paths(&placement.op, shape.profile).map_err(|e| recipe(e).at(&placement.at))?;
        }
        Ok(PackagePlan {
            name: name.clone(),
            part: None,
            at: at.clone(),
            placements,
            collisions: package.collisions.unwrap_or(shape.collisions),
            version: package.version.as_ref().map(ToString::to_string),
            post: self.hook(package.post.as_ref(), Point::Post, at)?,
            check: self.hook(package.check.as_ref(), Point::Check, at)?,
            place: shape.place.clone(),
            derived: Vec::new(),
        })
    }

    /// A Generator's archive, placed by its `place`.
    fn archive(
        &mut self,
        archive: &Archive,
        place: Arc<dyn Place>,
        at: Location,
    ) -> Result<Placement> {
        let job = match archive {
            Archive::Path { path, sha256, .. } => self.path(path, *sha256, &at)?,
            Archive::Url { url, sha256, .. } => JobKey::Url(url.clone(), *sha256),
            Archive::InlineB64 { inline_b64, .. } => JobKey::Bytes(inline_b64.to_vec()),
            Archive::InlineXz { inline_xz, .. } => JobKey::Xz(inline_xz.to_vec()),
            Archive::Github { github, sha256, .. } => JobKey::Github(github.clone(), *sha256),
            Archive::GithubFile {
                github_file,
                sha256,
                ..
            } => JobKey::GithubFile(github_file.clone(), *sha256),
            Archive::GoogleDrive {
                google_drive,
                sha256,
                ..
            } => JobKey::GoogleDrive(google_drive.clone(), *sha256),
            Archive::GithubTree { github_tree, .. } => JobKey::GithubTree(github_tree.clone()),
        };
        Ok(Placement {
            job: self.add(job, &at),
            member: None,
            op: Op::Place(place),
            transform: self.hook(archive.transform(), Point::Transform, &at)?,
            at,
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
            Main::GoogleDrive {
                google_drive,
                sha256,
                placement,
                ..
            } => (
                JobKey::GoogleDrive(google_drive.clone(), *sha256),
                placement,
            ),
            Main::GithubTree {
                github_tree,
                placement,
                ..
            } => (JobKey::GithubTree(github_tree.clone()), placement),
        };
        let (op, member) = match &placement.0 {
            package::Placement::To { to, member } => (Op::To(to.clone()), member.clone()),
            package::Placement::Unpack { unpack } => (Op::Unpack(unpack.clone()), None),
            package::Placement::Extract { extract } => (Op::Extract(extract.clone()), None),
            package::Placement::Folder { folder } => (Op::Folder(folder.clone()), None),
        };
        let several = match job {
            JobKey::GithubTree(_) => Some("a github_tree"),
            JobKey::Folder(_) => Some("a folder"),
            _ => None,
        };
        if let (Some(what), Op::To(_), None) = (several, &op, &member) {
            return Err(recipe(format!(
                "{what} holds several files: place them with unpack, extract or folder, or take one with `member`"
            ))
            .at(&at));
        }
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
        let input = self.input(source, &at)?;
        Ok(Placement {
            job: input.job,
            member: input.member,
            op: Op::To(to.clone()),
            transform: input.transform,
            at,
        })
    }

    /// A source's job, the member to take from it, and its transform.
    fn input(&mut self, source: &Source, at: &Location) -> Result<Input> {
        let at = at.clone();
        let (job, member) = match source {
            Source::Path { path, .. } if path.is_folder() => {
                return Err(recipe(format!(
                    "{} is a folder, and a file's source is one file: place the folder as a package's source",
                    path.display()
                ))
                .at(&at));
            }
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
            Source::GoogleDrive {
                google_drive,
                sha256,
                member,
                ..
            } => (JobKey::GoogleDrive(google_drive.clone(), *sha256), member),
        };
        Ok(Input {
            job: self.add(job, &at),
            member: member.clone(),
            transform: self.hook(source.transform(), Point::Transform, &at)?,
        })
    }

    /// A local file's or folder's job, checked now so a missing one fails
    /// before any download.
    fn path(&self, path: &LocalPath, sha256: Option<Sha256>, at: &Location) -> Result<JobKey> {
        let local = self.base.join(path.as_path());
        if !path.is_folder() {
            sys::open_regular(&local).map_err(|error| crate::error::read(&local, error).at(at))?;
            return Ok(JobKey::Path(local, sha256));
        }
        if sha256.is_some() {
            return Err(recipe(format!(
                "{} is a folder: it takes no sha256, as its files are read on each build",
                path.display()
            ))
            .at(at));
        }
        // Without the trailing `/`, so a file is told apart from a folder.
        let unslashed: PathBuf = local.components().collect();
        match std::fs::symlink_metadata(&unslashed) {
            Ok(metadata) if metadata.is_dir() => Ok(JobKey::Folder(local)),
            Ok(_) => Err(recipe(format!(
                "{} is not a folder: drop the trailing / to name a file",
                path.display()
            ))
            .at(at)),
            Err(error) => Err(crate::error::read(&local, error).at(at)),
        }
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
        // Checked with the tree.
        Op::Place(_) => Vec::new(),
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
        let script = Path::new("/nonexistent").join("t.luau");
        assert!(
            error.contains(&format!("cannot read {}", script.display())),
            "{error}"
        );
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
        let file = Path::new("/nonexistent").join("missing.zip");
        assert!(
            error.contains(&format!("cannot read {}", file.display())),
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
