// SPDX-License-Identifier: 0BSD
//! Builds directory trees from declarative, hash-pinned recipes.
//!
//! A build runs in phases: parse, plan, fetch, place, validate, materialize
//! and publish. Only fetch uses the network, and nothing reaches the output
//! until the whole tree is known to be valid.
pub mod adopt;
pub mod archive;
pub mod blob;
pub mod cache;
pub mod card;
pub mod error;
pub mod fetch;
mod folder;
pub mod generator;
pub mod hash;
mod hooks;
pub mod lock;
mod materialize;
mod place;
pub mod plan;
pub mod profile;
mod publish;
pub mod recipe;
pub mod schema;
mod sys;
pub mod tree;
mod yaml;

use std::{collections::BTreeMap, path::Path};

use serde_json::json;

use self::{
    blob::{Blob, Readers},
    plan::JobKey,
    recipe::Name,
};
pub use self::{
    cache::Cache,
    error::{Error, ErrorKind, Location, Result},
    fetch::{
        Lock, Network,
        http::{BaseUrl, Roots, Transport},
        progress::{Download, readable_size},
    },
    hash::Sha256,
    lock::{LOCK_FILE, LockFile, Locked},
    plan::Plan,
    recipe::Recipe,
};

/// Hears what a build does. The library never prints.
pub trait Observer: Sync {
    /// Something under way, such as a download.
    fn progress(&self, _message: &str) {}
    /// The downloads under way, about once a second while there are any,
    /// then once with none left.
    fn downloads(&self, _downloads: &[Download]) {}
    /// Something the user should know, such as a file replaced by another
    /// package's, or a hook's `log.warn`.
    fn notice(&self, _message: &str) {}
    /// A hook's `log.info` or `print`.
    fn info(&self, _message: &str) {}
}

/// An observer that ignores everything.
pub struct Quiet;

impl Observer for Quiet {}

/// How a build runs.
pub struct Options<'a> {
    /// Where the recipe's relative paths start.
    pub base: &'a Path,
    /// The one target to build, whose tree is then the output. Without one,
    /// every target is built into a folder of the output named after it.
    pub target: Option<&'a str>,
    pub cache: &'a Cache,
    pub network: Network<'a>,
    pub observer: &'a dyn Observer,
    /// The recipe's lock, when it has one.
    pub lock: Option<Lock<'a>>,
}

/// What a build made.
#[derive(Clone, Debug)]
pub struct Report {
    /// The SHA-256 of everything the output depends on.
    pub identity: Sha256,
    pub targets: Vec<Name>,
    /// The lock's entries for the GitHub sources built: those the lock had,
    /// and those resolved.
    pub lock: Locked,
}

/// What [`lock()`] resolves again.
pub enum Refresh<'a> {
    /// Only what the lock lacks.
    Missing,
    /// Every GitHub source.
    All,
    /// The GitHub sources of the packages named, in any target.
    Packages(&'a [String]),
}

/// Checks a recipe without fetching anything: parse and plan.
pub fn check<G>(recipe: &Recipe<G>, base: &Path, target: Option<&str>) -> Result<Plan> {
    plan::plan(recipe, base, target)
}

/// Builds the recipe into `output`, which must not exist.
pub fn build<G>(recipe: &Recipe<G>, output: &Path, options: &Options<'_>) -> Result<Report> {
    publish::check_output(output)?;
    let mut built = trees(recipe, options)?;
    options
        .observer
        .progress(&format!("writing {}", output.display()));
    let staging = publish::Staging::new(output)?;
    match (options.target, built.targets.as_slice()) {
        (Some(_), [(_, tree)]) => {
            materialize::materialize(tree, staging.path(), &mut built.readers)?;
        }
        _ => {
            for (target, tree) in &built.targets {
                let folder = staging.path().join(target.name.as_str());
                std::fs::create_dir(&folder).map_err(|error| error::write(&folder, error))?;
                materialize::materialize(tree, &folder, &mut built.readers)?;
            }
        }
    }
    staging.publish()?;
    Ok(Report {
        identity: built.identity,
        targets: built
            .targets
            .into_iter()
            .map(|(target, _)| target.name)
            .collect(),
        lock: built.locked,
    })
}

/// The valid trees of a recipe, not yet written.
pub(crate) struct Built {
    pub identity: Sha256,
    pub locked: Locked,
    pub readers: Readers,
    pub targets: Vec<(plan::TargetPlan, tree::Tree)>,
}

/// Plans, fetches, places, runs the hooks and validates: everything a
/// build does but write.
pub(crate) fn trees<G>(recipe: &Recipe<G>, options: &Options<'_>) -> Result<Built> {
    let plan = plan::plan(recipe, options.base, options.target)?;
    let (blobs, locked) = fetch::fetch(
        &plan,
        options.cache,
        &options.network,
        options.observer,
        options.lock,
    )?;
    let identity = identity(&plan, &blobs);
    let mut readers = Readers::default();
    let mut archives = place::Archives::new(options.cache, &plan.limits, &blobs);
    let hooks = hooks::Hooks {
        cache: options.cache,
        limits: &plan.limits,
        observer: options.observer,
        identity,
    };
    let mut targets = Vec::new();
    for target in &plan.targets {
        let at = Location::default().target(&target.name);
        options
            .observer
            .progress(&format!("placing {}", target.name));
        let mut tree = place::place(target, &mut archives, &mut readers, &hooks)?;
        for package in &target.packages {
            hooks.post(package, &mut tree, &mut readers)?;
        }
        for package in &target.packages {
            hooks.check(package, &tree, &mut readers)?;
            if let Some(place) = &package.place {
                place
                    .check(&tree)
                    .map_err(|reason| Error::from(ErrorKind::Place(reason)).at(&package.at))?;
            }
            for derived in &package.derived {
                derived
                    .derive
                    .check(&tree)
                    .map_err(|reason| Error::from(ErrorKind::Place(reason)).at(&derived.at))?;
            }
        }
        tree.validate()
            .map_err(|reason| Error::from(ErrorKind::Profile(reason)).at(&at))?;
        for notice in tree.notices() {
            options
                .observer
                .notice(&format!("{}: {notice}", target.name));
        }
        targets.push((target.clone(), tree));
    }
    Ok(Built {
        identity,
        locked,
        readers,
        targets,
    })
}

/// Resolves the GitHub sources of every target of the recipe, fetching
/// them into the cache (and nothing else), and gives the recipe's whole lock. `options.lock`
/// is the lock so far, kept but for what `refresh` names; `options.target`
/// is ignored.
pub fn lock<G>(recipe: &Recipe<G>, options: &Options<'_>, refresh: &Refresh<'_>) -> Result<Locked> {
    let mut plan = plan::plan(recipe, options.base, None)?;
    // Other sources pin themselves: the lock needs none of their bytes.
    plan.jobs.retain(|job, _| {
        matches!(
            job,
            JobKey::Github(..) | JobKey::GithubFile(..) | JobKey::GithubTree(_)
        )
    });
    let mut kept = options
        .lock
        .map(|lock| lock.locked.clone())
        .unwrap_or_default();
    match refresh {
        Refresh::Missing => {}
        Refresh::All => kept = Locked::default(),
        Refresh::Packages(names) => {
            let mut jobs = Vec::new();
            for name in *names {
                let packages: Vec<_> = plan
                    .targets
                    .iter()
                    .flat_map(|target| &target.packages)
                    .filter(|package| package.name.as_str() == name)
                    .collect();
                if packages.is_empty() {
                    return Err(ErrorKind::Lock(format!("the recipe has no package {name}")).into());
                }
                for package in packages {
                    jobs.extend(package.placements.iter().map(|placement| &placement.job));
                    jobs.extend(
                        package
                            .derived
                            .iter()
                            .flat_map(|derived| derived.inputs.iter().map(|input| &input.job)),
                    );
                }
            }
            kept.forget(jobs);
        }
    }
    let lock = Lock {
        locked: &kept,
        frozen: false,
    };
    let (_, locked) = fetch::fetch(
        &plan,
        options.cache,
        &options.network,
        options.observer,
        Some(lock),
    )?;
    Ok(locked)
}

/// The SHA-256 of a canonical form of the plan, once every source's hash is known.
fn identity(plan: &Plan, blobs: &BTreeMap<JobKey, Blob>) -> Sha256 {
    let hook = |hook: Option<&plan::HookPlan>| hook.map(|hook| hook.identity.hex());
    let sha256 = |job: &JobKey| match blobs.get(job) {
        Some(Blob::File { sha256, .. }) => sha256.hex(),
        _ => String::new(),
    };
    let targets: Vec<_> = plan
        .targets
        .iter()
        .map(|target| {
            let packages: Vec<_> = target
                .packages
                .iter()
                .map(|package| {
                    let placements: Vec<_> = package
                        .placements
                        .iter()
                        .map(|placement| {
                            json!({
                                "sha256": sha256(&placement.job),
                                "member": placement.member.as_ref().map(ToString::to_string),
                                "op": placement.op.describe(),
                                "transform": hook(placement.transform.as_ref()),
                            })
                        })
                        .collect();
                    let mut package_json = json!({
                        "name": package.name.as_str(),
                        "collisions": package.collisions,
                        "placements": placements,
                        "post": hook(package.post.as_ref()),
                        "check": hook(package.check.as_ref()),
                    });
                    // Only a package in a part names it, and only one with
                    // derived files names them, so other builds keep their
                    // identity.
                    if let Some(part) = &package.part {
                        package_json["part"] = json!(part.as_str());
                    }
                    if !package.derived.is_empty() {
                        let derived: Vec<_> = package
                            .derived
                            .iter()
                            .map(|derived| {
                                let inputs: Vec<_> = derived
                                    .inputs
                                    .iter()
                                    .map(|input| {
                                        json!({
                                            "sha256": sha256(&input.job),
                                            "member": input.member.as_ref().map(ToString::to_string),
                                            "transform": hook(input.transform.as_ref()),
                                        })
                                    })
                                    .collect();
                                json!({"inputs": inputs, "derive": derived.derive.describe()})
                            })
                            .collect();
                        package_json["derived"] = json!(derived);
                    }
                    package_json
                })
                .collect();
            json!({
                "name": target.name.as_str(),
                "profile": target.profile,
                "packages": packages,
            })
        })
        .collect();
    let limits = &plan.limits;
    let canonical = json!({
        "parmentier": 1,
        "limits": {
            "archive_member": *limits.archive_member,
            "archive_total": *limits.archive_total,
            "hook_memory": *limits.hook_memory,
            "hook_ticks": limits.hook_ticks,
        },
        "targets": targets,
    });
    Sha256::of(canonical.to_string().as_bytes())
}
