// SPDX-License-Identifier: 0BSD
//! The command line.
use std::{
    env,
    io::{self, Read},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use parmentier_core::{
    Cache, Network, Observer, Options, Recipe, Transport, plan::Plan, schema::json_schema,
};

/// Builds directory trees, such as SD cards, from declarative, hash-pinned recipes.
#[derive(Parser)]
#[command(name = "parm", version)]
pub struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Builds the recipe into OUT, which must not exist.
    Build {
        /// The recipe, or - to read it from stdin.
        recipe: PathBuf,
        /// The folder to make.
        #[arg(short, long)]
        out: PathBuf,
        /// Builds only this target: OUT is then its tree. Without it, OUT
        /// holds one folder per target.
        #[arg(long)]
        target: Option<String>,
        /// Uses the cache only, and fails if something is missing from it.
        #[arg(long)]
        offline: bool,
        /// Where the recipe's relative paths start. Default: the recipe's
        /// folder, or the current folder for stdin.
        #[arg(long)]
        base: Option<PathBuf>,
    },
    /// Checks the recipe without fetching anything, and lists what goes where.
    Check {
        /// The recipe, or - to read it from stdin.
        recipe: PathBuf,
        /// Checks only this target.
        #[arg(long)]
        target: Option<String>,
        /// Where the recipe's relative paths start.
        #[arg(long)]
        base: Option<PathBuf>,
    },
    /// Prints the recipe's JSON Schema, for editors.
    Schema,
    /// Manages the cache named by PARMENTIER_CACHE.
    Cache {
        #[command(subcommand)]
        command: CacheCommand,
    },
}

#[derive(Subcommand)]
enum CacheCommand {
    /// Prints the cache folder.
    Path,
    /// Removes partial downloads, and files no build used for a while.
    Gc {
        /// Removes files unused for this many days.
        #[arg(long, default_value_t = 30)]
        older_than: u64,
    },
    /// Hashes every cached file, and removes those that changed.
    Verify,
}

/// Prints progress and notices to stderr.
struct Printer;

impl Observer for Printer {
    fn progress(&self, message: &str) {
        eprintln!("{message}");
    }

    fn notice(&self, message: &str) {
        eprintln!("note: {message}");
    }
}

const CACHE_VARIABLE: &str = "PARMENTIER_CACHE";

impl Cli {
    pub fn run(self) -> Result<()> {
        match self.command {
            Command::Build {
                recipe,
                out,
                target,
                offline,
                base,
            } => {
                let (recipe, base) = read_recipe(&recipe, base)?;
                let cache = match env::var_os(CACHE_VARIABLE) {
                    Some(root) => Cache::open(PathBuf::from(root))?,
                    None => Cache::temporary()?,
                };
                let transport = Transport {
                    github_token: env::var("GITHUB_TOKEN")
                        .ok()
                        .filter(|token| !token.is_empty()),
                    ..Transport::default()
                };
                let options = Options {
                    base: &base,
                    target: target.as_deref(),
                    cache: &cache,
                    network: if offline {
                        Network::Offline
                    } else {
                        Network::Online(&transport)
                    },
                    observer: &Printer,
                };
                let report = parmentier_core::build(&recipe, &out, &options)?;
                eprintln!("built {} (identity {})", out.display(), report.identity);
                Ok(())
            }
            Command::Check {
                recipe,
                target,
                base,
            } => {
                let (recipe, base) = read_recipe(&recipe, base)?;
                let plan = parmentier_core::check(&recipe, &base, target.as_deref())?;
                print_plan(&plan);
                Ok(())
            }
            Command::Schema => {
                print!("{}", json_schema());
                Ok(())
            }
            Command::Cache { command } => {
                let Some(root) = env::var_os(CACHE_VARIABLE) else {
                    bail!("{CACHE_VARIABLE} is not set: each build uses a temporary cache");
                };
                let cache = Cache::open(PathBuf::from(root))?;
                match command {
                    CacheCommand::Path => println!("{}", cache.root().display()),
                    CacheCommand::Gc { older_than } => {
                        let days = Duration::from_secs(older_than.saturating_mul(24 * 60 * 60));
                        let collected = cache.gc(days)?;
                        eprintln!(
                            "removed {} files ({} bytes) and {} partial downloads",
                            collected.blobs, collected.bytes, collected.partial
                        );
                    }
                    CacheCommand::Verify => {
                        let verified = cache.verify()?;
                        for sha256 in &verified.removed {
                            eprintln!("removed {sha256}: its content did not match its name");
                        }
                        eprintln!(
                            "checked {} files, removed {}",
                            verified.checked,
                            verified.removed.len()
                        );
                    }
                }
                Ok(())
            }
        }
    }
}

/// Reads and parses the recipe, and finds where its relative paths start.
fn read_recipe(path: &Path, base: Option<PathBuf>) -> Result<(Recipe, PathBuf)> {
    let (text, folder) = if path == Path::new("-") {
        let mut text = String::new();
        io::stdin()
            .read_to_string(&mut text)
            .context("cannot read the recipe from stdin")?;
        (
            text,
            env::current_dir().context("cannot find the current folder")?,
        )
    } else {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        let folder = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.to_owned(),
            _ => PathBuf::from("."),
        };
        (text, folder)
    };
    let recipe = Recipe::parse(&text).map_err(|error| {
        let name = if path == Path::new("-") {
            "stdin".to_owned()
        } else {
            path.display().to_string()
        };
        anyhow::Error::new(error).context(name)
    })?;
    Ok((recipe, base.unwrap_or(folder)))
}

/// One line per placement: where it is in the recipe, what it places, and from where.
fn print_plan(plan: &Plan) {
    for target in &plan.targets {
        for package in &target.packages {
            for placement in &package.placements {
                let source = plan
                    .jobs
                    .get(&placement.job)
                    .map(|job| job.source.to_string())
                    .unwrap_or_default();
                let member = placement
                    .member
                    .as_ref()
                    .map(|member| format!(" {member} of"))
                    .unwrap_or_default();
                println!(
                    "{} › {}: {} ←{member} {source}",
                    target.name, package.name, placement.op
                );
            }
        }
    }
}
