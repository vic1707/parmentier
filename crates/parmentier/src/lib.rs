// SPDX-License-Identifier: 0BSD
//! parmentier's command line, for `parm` and for programs with Generators
//! of their own.
//!
//! A program with Generators gets the whole command in one line:
//!
//! ```no_run
//! fn main() -> std::process::ExitCode {
//!     // `()` here, `(Apps, Bootmii)` in a program with Generators.
//!     parmentier::main::<()>("wii-sd", env!("CARGO_PKG_VERSION"))
//! }
//! ```
//!
//! A program with a command line of its own can nest [`Cli`] as one of its
//! subcommands, then call [`Cli::run`] and [`report`].
mod adopt;
mod card;

use std::{
    env, fmt,
    io::{self, IsTerminal, Read},
    ops::Range,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Mutex,
    time::Duration,
};

use annotate_snippets::{AnnotationKind, Level, Renderer, Snippet};
use anyhow::{Context, Result, bail};
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use parmentier_core::{
    Cache, Download, LOCK_FILE, Lock, LockFile, Locked, Network, Observer, Options, Recipe,
    Refresh, Transport,
    card::{Comparison, Look, Take},
    generator::Generators,
    plan::Plan,
    schema::json_schema_with,
};

/// Runs the command line as `name`, reading recipes with the Generators `G`,
/// and prints any error. `G` is `()` for none, or a tuple of up to eight.
pub fn main<G: Generators>(name: &'static str, version: &'static str) -> ExitCode {
    let command = Cli::command().name(name).bin_name(name).version(version);
    let result = command
        .try_get_matches()
        .and_then(|matches| Cli::from_arg_matches(&matches));
    match result {
        Ok(cli) => match cli.run::<G>() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => report(&error),
        },
        // Help and the version are "errors" that clap prints to stdout.
        Err(error) => {
            let _ = error.print();
            ExitCode::from(u8::try_from(error.exit_code()).unwrap_or(1))
        }
    }
}

/// Prints an error from [`Cli::run`] to stderr: with the recipe's line when
/// it names one.
pub fn report(error: &anyhow::Error) -> ExitCode {
    match error.downcast_ref::<Shown>() {
        Some(shown) => eprintln!("{shown}"),
        None => eprintln!("error: {error:#}"),
    }
    ExitCode::FAILURE
}

/// Builds directory trees, such as SD cards, from declarative, hash-pinned recipes.
#[derive(Parser)]
#[command(name = "parm", version)]
pub struct Cli {
    #[command(subcommand)]
    command: Command,
    /// Never shows the recipe's lines in errors, such as for a recipe
    /// decrypted by sops: an error then names only its line.
    #[arg(long, global = true)]
    no_snippet: bool,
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
        /// Stops if the lock lacks a GitHub source, rather than adding it.
        #[arg(long)]
        locked: bool,
        #[command(flatten)]
        lock: LockArgs,
    },
    /// Resolves the recipe's GitHub sources that parmentier.lock lacks, and
    /// adds them to it. Removes the entries the recipe no longer uses.
    Lock {
        /// The recipe, or - to read it from stdin.
        recipe: PathBuf,
        /// Where the recipe's relative paths start.
        #[arg(long)]
        base: Option<PathBuf>,
        #[command(flatten)]
        lock: LockArgs,
    },
    /// Resolves again the GitHub sources of the packages named, or of every
    /// package, and updates parmentier.lock.
    Update {
        /// The recipe, or - to read it from stdin.
        recipe: PathBuf,
        /// Packages to resolve again, in any target. Default: all of them.
        packages: Vec<String>,
        /// Where the recipe's relative paths start.
        #[arg(long)]
        base: Option<PathBuf>,
        #[command(flatten)]
        lock: LockArgs,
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
    /// Compares the recipe's tree with CARD, a folder such as a mounted SD
    /// card, and lists what `parm sync` would change there, by package. A
    /// folder whose files all change alike takes one line, and a package
    /// whose files all do none: -v lists every file.
    Diff {
        /// The recipe, or - to read it from stdin.
        recipe: PathBuf,
        /// The card's folder.
        card: PathBuf,
        /// Shows how each changed text file differs, the card's first. With
        /// PARMENTIER_DIFF set, such as to `nvim -d`, `delta` or `difft`, runs
        /// that tool on read-only copies of the file's two sides instead.
        #[arg(long)]
        content: bool,
        /// Also lists the card's files and empty folders that the recipe does
        /// not place, no sync recorded, and the target's `ignore` does not
        /// cover.
        #[arg(long)]
        untracked: bool,
        #[command(flatten)]
        levels: Levels,
        #[command(flatten)]
        card_args: CardArgs,
    },
    /// Makes CARD hold the recipe's tree. It adds, replaces and removes the
    /// recipe's files, keeps the card's own changes, and never touches a file
    /// the recipe did not place unless --prune. A text file both changed is
    /// merged when their changes are on lines apart. A conflict is left as
    /// the card has it, and said, unless --force or --take settles it for the
    /// recipe.
    Sync {
        /// The recipe, or - to read it from stdin.
        recipe: PathBuf,
        /// The card's folder.
        card: PathBuf,
        /// Makes every file of the recipe's tree the recipe's, even one the
        /// card changed or removed, kept before or in conflict.
        #[arg(long)]
        force: bool,
        /// Settles conflicts: `recipe` or `card` settles all of them,
        /// `recipe:PATH` or `card:PATH` one, or a merge instead of merging.
        /// Give it once per choice; it comes after --force.
        #[arg(long, value_name = "SIDE[:PATH]", value_parser = card::parse_take)]
        take: Vec<Take>,
        /// Prints what would change, and changes nothing.
        #[arg(long)]
        dry_run: bool,
        /// Also removes what `diff --untracked` lists, and the folders that
        /// leaves empty: the card then holds the recipe's tree and what the
        /// target's `ignore` covers, nothing else.
        #[arg(long)]
        prune: bool,
        #[command(flatten)]
        levels: Levels,
        #[command(flatten)]
        card_args: CardArgs,
    },
    /// Prints a package that places files of CARD the recipe does not, to
    /// paste under the target's packages. Text that YAML holds exactly is
    /// kept inline, any other file xz-compressed, unless --local.
    Adopt {
        /// The recipe, or - to read it from stdin.
        recipe: PathBuf,
        /// The card's folder.
        card: PathBuf,
        /// Files from the card's root, such as /bootloader/nyx.ini, or folders
        /// whose untracked files are all adopted.
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<String>,
        /// Copies the files under DIR, relative to the recipe's folder (to
        /// the current one, or --base, for a recipe from stdin), and places
        /// them with `path`.
        #[arg(long, value_name = "DIR")]
        local: Option<PathBuf>,
        /// The package's name. Default: the first file's, such as nyx-ini.
        #[arg(long, value_parser = parse_name)]
        name: Option<parmentier_core::recipe::Name>,
        #[command(flatten)]
        card_args: CardArgs,
    },
    /// Prints the recipe's JSON Schema, for editors.
    Schema,
    /// Manages the cache named by PARMENTIER_CACHE.
    Cache {
        #[command(subcommand)]
        command: CacheCommand,
    },
}

/// A package name given on the command line.
fn parse_name(text: &str) -> Result<parmentier_core::recipe::Name, String> {
    parmentier_core::recipe::Name::try_from(text.to_owned()).map_err(|error| error.to_string())
}

/// How much `parm diff` and `parm sync` print.
#[derive(clap::Args)]
struct Levels {
    /// Prints only the totals and the conflicts.
    #[arg(short, long, conflicts_with = "verbose")]
    quiet: bool,
    /// Prints every file, folders and whole packages too.
    #[arg(short, long)]
    verbose: bool,
}

impl Levels {
    fn detail(&self, content: bool) -> card::Detail {
        match (self.quiet, self.verbose) {
            (true, _) => card::Detail::Totals,
            (_, true) => card::Detail::Files { content },
            _ => card::Detail::Short { content },
        }
    }
}

#[derive(clap::Args)]
struct CardArgs {
    /// The target the card holds. Default: the one it was last synced from,
    /// or the recipe's only one.
    #[arg(long)]
    target: Option<String>,
    /// Uses the cache only, and fails if something is missing from it.
    #[arg(long)]
    offline: bool,
    /// Where the recipe's relative paths start. Default: the recipe's
    /// folder, or the current folder for stdin.
    #[arg(long)]
    base: Option<PathBuf>,
    /// Stops if the lock lacks a GitHub source, rather than adding it.
    #[arg(long)]
    locked: bool,
    /// Reads every file on the card, even those whose size and time are as
    /// the last sync left them.
    #[arg(long)]
    verify: bool,
    #[command(flatten)]
    lock: LockArgs,
}

/// A card compared, and the cache holding the recipe's files until the
/// sync writes them.
struct Compared {
    comparison: Comparison,
    /// Where the recipe's relative paths start.
    base: PathBuf,
    _cache: Cache,
}

/// A recipe's lock while a command uses it.
struct Locking {
    place: Option<LockPlace>,
    file: LockFile,
    old: Locked,
    frozen: bool,
}

impl Locking {
    /// The recipe's lock, if it has one. `frozen` (`--locked`) needs one.
    fn open(recipe: &Path, base: &Path, args: &LockArgs, frozen: bool) -> Result<Self> {
        let place = args.place(recipe, base);
        if frozen && place.is_none() {
            bail!("--locked needs a lock: name the recipe with --lock-as");
        }
        let file = match &place {
            Some(place) => LockFile::read(&place.path)?,
            None => LockFile::default(),
        };
        let old = place
            .as_ref()
            .map(|place| file.recipe(&place.name))
            .unwrap_or_default();
        Ok(Self {
            place,
            file,
            old,
            frozen,
        })
    }

    fn lock(&self) -> Option<Lock<'_>> {
        self.place.as_ref().map(|_| Lock {
            locked: &self.old,
            frozen: self.frozen,
        })
    }

    /// Saves what a build resolved, unless the lock is frozen. A build of
    /// every target replaces the recipe's entries, dropping those it no
    /// longer uses; a build of one adds to them.
    fn save(self, new: Locked, every_target: bool) -> Result<()> {
        let (Some(place), false) = (&self.place, self.frozen) else {
            return Ok(());
        };
        let new = if every_target {
            new
        } else {
            let mut merged = self.old.clone();
            merged.merge(new);
            merged
        };
        place.save(self.file, &self.old, new)
    }
}

#[derive(clap::Args)]
struct LockArgs {
    /// The recipe's name in parmentier.lock, needed for a recipe read from
    /// stdin, whose lock is then in the --base folder. Without it, such a
    /// recipe builds without a lock.
    #[arg(long, value_name = "NAME")]
    lock_as: Option<String>,
}

/// Where a recipe's lock is, and the recipe's name in it.
struct LockPlace {
    path: PathBuf,
    name: String,
}

impl LockArgs {
    fn place(&self, recipe: &Path, base: &Path) -> Option<LockPlace> {
        if recipe == Path::new("-") {
            let name = self.lock_as.clone()?;
            return Some(LockPlace {
                path: base.join(LOCK_FILE),
                name,
            });
        }
        let (path, name) = parmentier_core::lock::beside(recipe)?;
        Some(LockPlace {
            path,
            name: self.lock_as.clone().unwrap_or(name),
        })
    }
}

impl LockPlace {
    /// Replaces the recipe's entries with `locked`, when they changed, and
    /// says what changed.
    fn save(&self, mut file: LockFile, old: &Locked, locked: Locked) -> Result<()> {
        let changes = old.changes(&locked);
        if changes.is_empty() {
            return Ok(());
        }
        for change in &changes {
            eprintln!("lock: {change}");
        }
        file.set(&self.name, locked);
        file.write(&self.path)?;
        eprintln!("wrote {}", self.path.display());
        Ok(())
    }
}

/// The cache PARMENTIER_CACHE names, or a temporary one, which `printer`
/// mentions.
fn open_cache(printer: &Printer) -> Result<Cache> {
    Ok(match env::var_os(CACHE_VARIABLE) {
        Some(root) => Cache::open(PathBuf::from(root))?,
        None => {
            printer.notice(&format!(
                "{CACHE_VARIABLE} is not set: downloads are kept for this build only"
            ));
            Cache::temporary()?
        }
    })
}

fn transport() -> Transport {
    Transport {
        github_token: env::var("GITHUB_TOKEN")
            .ok()
            .filter(|token| !token.is_empty()),
        ..Transport::default()
    }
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

/// Prints progress, notices and hook logs to stderr. On a terminal, the
/// downloads under way stay on the last line; elsewhere they get a line
/// every [`QUIET_TICKS`] seconds.
struct Printer {
    terminal: bool,
    state: Mutex<Status>,
}

/// How many reports pass between two lines of downloads, off a terminal.
const QUIET_TICKS: u32 = 10;

#[derive(Default)]
struct Status {
    /// The downloads line shown last on the terminal, empty when none is.
    line: String,
    /// The reports since the last line, off a terminal.
    ticks: u32,
}

impl Printer {
    fn new() -> Self {
        Self {
            terminal: io::stderr().is_terminal(),
            state: Mutex::default(),
        }
    }

    /// Prints `message` above the downloads line.
    fn line(&self, message: &str) {
        let Ok(state) = self.state.lock() else {
            eprintln!("{message}");
            return;
        };
        if state.line.is_empty() {
            eprintln!("{message}");
        } else {
            eprint!("\r\x1b[2K{message}\n");
            show(&state.line);
        }
    }
}

/// Shows the downloads line, clipped rather than wrapped, so the next one
/// replaces it.
fn show(line: &str) {
    eprint!("\r\x1b[2K\x1b[?7l{line}\x1b[?7h");
}

impl Observer for Printer {
    fn progress(&self, message: &str) {
        self.line(message);
    }

    fn downloads(&self, downloads: &[Download]) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        let line = downloads
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(" · ");
        if self.terminal {
            if line.is_empty() {
                eprint!("\r\x1b[2K");
            } else {
                show(&format!("receiving {line}"));
            }
            state.line = if line.is_empty() {
                line
            } else {
                format!("receiving {line}")
            };
        } else {
            state.ticks += 1;
            if state.ticks >= QUIET_TICKS && !line.is_empty() {
                state.ticks = 0;
                eprintln!("still receiving {line}");
            }
        }
    }

    fn notice(&self, message: &str) {
        self.line(&format!("note: {message}"));
    }

    fn info(&self, message: &str) {
        self.line(message);
    }
}

const CACHE_VARIABLE: &str = "PARMENTIER_CACHE";

impl Cli {
    /// `parm lock` and `parm update`.
    fn lock<G: Generators>(
        snippets: bool,
        path: &Path,
        base: Option<PathBuf>,
        lock: &LockArgs,
        refresh: &Refresh<'_>,
    ) -> Result<()> {
        let (source, base) = read_recipe(path, base, snippets)?;
        let Some(place) = lock.place(path, &base) else {
            bail!("a recipe read from stdin needs --lock-as NAME, its name in the lock");
        };
        let recipe = source.parse::<G>()?;
        let printer = Printer::new();
        let cache = open_cache(&printer)?;
        let transport = transport();
        let file = LockFile::read(&place.path)?;
        let old = file.recipe(&place.name);
        let options = Options {
            base: &base,
            target: None,
            cache: &cache,
            network: Network::Online(&transport),
            observer: &printer,
            lock: Some(Lock {
                locked: &old,
                frozen: false,
            }),
        };
        let locked = parmentier_core::lock(&recipe, &options, refresh)
            .map_err(|error| source.explain(error))?;
        let unchanged = old == locked;
        place.save(file, &old, locked)?;
        if unchanged {
            eprintln!("{} is up to date", place.path.display());
        }
        Ok(())
    }

    /// Compares the card with the recipe's tree. With `save_lock`, saves
    /// what the lock gained.
    fn compare<G: Generators>(
        snippets: bool,
        path: &Path,
        card: &Path,
        args: &CardArgs,
        untracked: bool,
        save_lock: bool,
    ) -> Result<Compared> {
        let (source, base) = read_recipe(path, args.base.clone(), snippets)?;
        let locking = Locking::open(path, &base, &args.lock, args.locked)?;
        let recipe = source.parse::<G>()?;
        let printer = Printer::new();
        let cache = open_cache(&printer)?;
        let transport = transport();
        let options = Options {
            base: &base,
            target: args.target.as_deref(),
            cache: &cache,
            network: if args.offline {
                Network::Offline
            } else {
                Network::Online(&transport)
            },
            observer: &printer,
            lock: locking.lock(),
        };
        let look = Look {
            verify: args.verify,
            untracked,
        };
        let comparison = parmentier_core::card::compare(&recipe, card, &options, look)
            .map_err(|error| source.explain(error))?;
        if save_lock {
            locking.save(comparison.locked().clone(), false)?;
        }
        Ok(Compared {
            comparison,
            base,
            _cache: cache,
        })
    }

    /// Runs the command, reading recipes with the Generators `G`.
    pub fn run<G: Generators>(self) -> Result<()> {
        match self.command {
            Command::Build {
                recipe,
                out,
                target,
                offline,
                base,
                locked,
                lock,
            } => {
                let (source, base) = read_recipe(&recipe, base, !self.no_snippet)?;
                let locking = Locking::open(&recipe, &base, &lock, locked)?;
                let recipe = source.parse::<G>()?;
                let printer = Printer::new();
                let cache = open_cache(&printer)?;
                let transport = transport();
                let options = Options {
                    base: &base,
                    target: target.as_deref(),
                    cache: &cache,
                    network: if offline {
                        Network::Offline
                    } else {
                        Network::Online(&transport)
                    },
                    observer: &printer,
                    lock: locking.lock(),
                };
                let report = parmentier_core::build(&recipe, &out, &options)
                    .map_err(|error| source.explain(error))?;
                eprintln!("built {} (identity {})", out.display(), report.identity);
                locking.save(report.lock, target.is_none())
            }
            Command::Diff {
                recipe,
                card,
                content,
                untracked,
                levels,
                card_args,
            } => {
                let tool = match content {
                    true => card::DiffTool::from_env()?,
                    false => None,
                };
                let mut compared = Self::compare::<G>(
                    !self.no_snippet,
                    &recipe,
                    &card,
                    &card_args,
                    untracked,
                    false,
                )?;
                card::print(
                    &mut compared.comparison,
                    levels.detail(content),
                    false,
                    tool.as_ref(),
                )
            }
            Command::Sync {
                recipe,
                card,
                force,
                take,
                dry_run,
                prune,
                levels,
                card_args,
            } => {
                let mut compared = Self::compare::<G>(
                    !self.no_snippet,
                    &recipe,
                    &card,
                    &card_args,
                    prune,
                    !dry_run,
                )?;
                if force {
                    compared.comparison.force();
                }
                for take in &take {
                    compared.comparison.settle(take)?;
                }
                card::print(&mut compared.comparison, levels.detail(false), prune, None)?;
                if dry_run {
                    eprintln!("dry run: the card is unchanged");
                    return Ok(());
                }
                let printer = Printer::new();
                let Compared {
                    comparison, _cache, ..
                } = compared;
                comparison.sync(&printer, prune)?;
                eprintln!("synced {}", card.display());
                Ok(())
            }
            Command::Lock { recipe, base, lock } => {
                Self::lock::<G>(!self.no_snippet, &recipe, base, &lock, &Refresh::Missing)
            }
            Command::Update {
                recipe,
                packages,
                base,
                lock,
            } => {
                let refresh = if packages.is_empty() {
                    Refresh::All
                } else {
                    Refresh::Packages(&packages)
                };
                Self::lock::<G>(!self.no_snippet, &recipe, base, &lock, &refresh)
            }
            Command::Check {
                recipe,
                target,
                base,
            } => {
                let (source, base) = read_recipe(&recipe, base, !self.no_snippet)?;
                let recipe = source.parse::<G>()?;
                let plan = parmentier_core::check(&recipe, &base, target.as_deref())
                    .map_err(|error| source.explain(error))?;
                print_plan(&plan);
                Ok(())
            }
            Command::Adopt {
                recipe,
                card,
                paths,
                local,
                name,
                card_args,
            } => {
                let compared =
                    Self::compare::<G>(!self.no_snippet, &recipe, &card, &card_args, true, false)?;
                let package = adopt::package(
                    &compared.comparison,
                    &compared.base,
                    &paths,
                    local.as_deref(),
                    name,
                )?;
                print!("{package}");
                Ok(())
            }
            Command::Schema => {
                print!("{}", json_schema_with::<G>());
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

/// The recipe's text, and the name errors give it.
struct Source {
    name: String,
    text: String,
    /// Whether errors show the recipe's lines.
    snippets: bool,
}

/// An error written out in full, with the recipe's line it names.
#[derive(Debug)]
struct Shown(String);

impl fmt::Display for Shown {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for Shown {}

impl Source {
    fn parse<G: Generators>(&self) -> Result<Recipe<G>> {
        Recipe::parse_with::<G>(&self.text).map_err(|error| self.explain(error))
    }

    /// The error, shown with the recipe's line it names, or else after the
    /// recipe's name.
    fn explain(&self, error: parmentier_core::Error) -> anyhow::Error {
        match self.snippet(&error) {
            Some(shown) => Shown(shown).into(),
            None => anyhow::Error::new(error).context(self.name.clone()),
        }
    }

    /// The error with the line it names, when snippets are on and it names one.
    fn snippet(&self, error: &parmentier_core::Error) -> Option<String> {
        if !self.snippets {
            return None;
        }
        let at = error.location()?;
        let span = span(&self.text, at.line?, at.column.unwrap_or(1))?;
        let place = at.place();
        let title = error.kind().to_string();
        let report = &[Level::ERROR.primary_title(&title).element(
            Snippet::source(&self.text).path(&self.name).annotation(
                AnnotationKind::Primary
                    .span(span)
                    .label((!place.is_empty()).then_some(place.as_str())),
            ),
        )];
        let renderer = if io::stderr().is_terminal() && env::var_os("NO_COLOR").is_none() {
            Renderer::styled()
        } else {
            Renderer::plain()
        };
        Some(renderer.render(report))
    }
}

/// The bytes of `text` from a line and column, both from 1, to the line's end.
fn span(text: &str, line: u64, column: u64) -> Option<Range<usize>> {
    let before = usize::try_from(line.checked_sub(1)?).ok()?;
    let start: usize = text.split_inclusive('\n').take(before).map(str::len).sum();
    let row = text.get(start..)?.lines().next()?;
    let column = usize::try_from(column.saturating_sub(1)).ok()?;
    let from = row
        .char_indices()
        .nth(column)
        .map_or(row.len(), |(byte, _)| byte);
    let to = row.trim_end().len().max(from);
    Some(start + from..start + to)
}

/// Reads the recipe, and finds where its relative paths start.
fn read_recipe(path: &Path, base: Option<PathBuf>, snippets: bool) -> Result<(Source, PathBuf)> {
    let (name, text, folder) = if path == Path::new("-") {
        let mut text = String::new();
        io::stdin()
            .read_to_string(&mut text)
            .context("cannot read the recipe from stdin")?;
        (
            "stdin".to_owned(),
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
        (path.display().to_string(), text, folder)
    };
    let source = Source {
        name,
        text,
        snippets,
    };
    Ok((source, base.unwrap_or(folder)))
}

/// One line per placement: where it is in the recipe, what it places, and from where.
fn print_plan(plan: &Plan) {
    for target in &plan.targets {
        for package in &target.packages {
            let owner = package.owner();
            for placement in &package.placements {
                let source = &placement.job;
                let member = placement
                    .member
                    .as_ref()
                    .map(|member| format!(" {member} of"))
                    .unwrap_or_default();
                println!(
                    "{} › {owner}: {} ←{member} {source}",
                    target.name, placement.op
                );
            }
            for derived in &package.derived {
                let inputs: Vec<String> = derived
                    .inputs
                    .iter()
                    .map(|input| match &input.member {
                        Some(member) => format!("{member} of {}", input.job),
                        None => input.job.to_string(),
                    })
                    .collect();
                println!(
                    "{} › {owner}: derive {} ← {}",
                    target.name,
                    derived.derive.describe(),
                    inputs.join(", ")
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::span;

    #[test]
    fn spans_run_from_the_column_to_the_line_end() {
        let text = "a: 1\nbé: [x, y]  \n";
        assert_eq!(span(text, 2, 5), Some(10..16));
        assert_eq!(&text[10..16], "[x, y]");
        assert_eq!(span(text, 1, 1), Some(0..4));
        assert_eq!(span(text, 3, 1), None);
        assert_eq!(span(text, 0, 1), None);
    }
}
