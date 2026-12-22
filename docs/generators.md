# Writing a Generator

A Generator adds a key to parmentier's targets. wiiform's `apps` is one:

```yaml
targets:
  usb:
    profile: fat32
    apps:
      cleanrip:
        github: { repo: emukidid/cleanrip, tag: 2.4.1, asset: CleanRip-v2.4.1.zip }
        sha256: 0a680f02f14faa75b995bbcd0850bbde411f10e56d787433b8bef28bf405b00f
```

The key's value is read into a Rust type you choose. Your code turns it into
packages, and parmentier builds those like any other: fetched, checked,
placed, hooked and validated.

The complete example is [`examples/apps-generator`](../examples/apps-generator).
This guide walks through it.

## When to write one

Write a Generator when many packages follow one rule that a recipe would
otherwise repeat, such as "an app's folder becomes `apps/<name>/`". Before
writing one, check whether plain packages already do the job:

- A placement (`to`, `unpack`, `extract`, `folder`) covers most archives.
- A `post` hook covers a small edit of the placed tree.
- YAML anchors cover a repeated source.

A Generator is Rust code in your own crate. It ships with your program,
not with the recipe.

## Generators are static

parmentier knows your Generators when your program is compiled. There is no
registry to fill at run time. You name them as a tuple type when you read a
recipe or print its schema:

```rust
use parmentier_core::{Recipe, schema::json_schema_with};

type Mine = (Apps, Bootmii);              // up to eight

let recipe = Recipe::parse_with::<Mine>(&text)?;
let schema = json_schema_with::<Mine>();
parmentier_core::build(&recipe, &out, &options)?;
```

`Recipe::parse(text)` is `Recipe::parse_with::<()>(text)`: no Generators.
The `parm` command reads recipes that way, so it refuses `apps`.

## Your own command

The `parmentier` crate gives your program parmentier's whole command line,
`build`, `check`, `schema` and `cache`, with your Generators:

```rust
fn main() -> std::process::ExitCode {
    parmentier::main::<(Apps, Bootmii)>("wii-sd", env!("CARGO_PKG_VERSION"))
}
```

`wii-sd schema` then prints the schema with your keys, and errors show the
recipe's line as `parm`'s do. The cache is `PARMENTIER_CACHE`, shared with
`parm`.

A program with a command line of its own nests `parmentier::Cli` as one of
its subcommands; it is a clap `Parser`:

```rust
#[derive(clap::Subcommand)]
enum Command {
    /// Builds the SD card.
    Sd(parmentier::Cli),
    // …
}

// …
Command::Sd(cli) => match cli.run::<(Apps, Bootmii)>() {
    Ok(()) => ExitCode::SUCCESS,
    Err(error) => parmentier::report(&error),
},
```

`report` prints the error with the recipe's line, as `parm` does.

Reading a Generator's value straight from the recipe, with no type erasure,
keeps line numbers: an error inside `apps` names its own line.

## The trait

```rust
pub trait Generator: 'static {
    /// The target key, such as `apps`.
    const KEY: &'static str;
    /// The key's value, as the recipe gives it.
    type Settings: DeserializeOwned + JsonSchema + Debug + Send + Sync;

    /// Turns the settings into packages. Pure: no I/O.
    fn plan(settings: &Self::Settings, cx: &mut PlanCx<'_>) -> Result<Vec<PackagePlan>>;
}
```

- **`KEY`** must differ from the core's target keys, `profile`,
  `collisions` and `packages`, and from your other Generators' keys. Those
  keys are read first, so a Generator using one would never see its value.
- **`Settings`** is read with serde, and its JSON Schema joins the recipe's
  schema. Make it as strict as the recipe should be: the schema and the
  parser must agree.
- **`plan`** gets the settings and a `PlanCx`. It opens no file and no
  connection. parmentier fetches what the packages name, after every
  Generator has planned.

Errors are parmentier's own: `ErrorKind::Recipe(message).into()`. parmentier
adds the place: `sd › apps (line 12): …`.

There are two kinds of Generator. Most are a kind of package. Some are
settings that become a few files.

## A kind of package: `Packages<E>`

If your key is a map of named things, each with a source, take
`Packages<E>` as your settings:

```rust
use parmentier_core::recipe::Packages;

impl Generator for Apps {
    const KEY: &'static str = "apps";
    type Settings = Packages<AppKeys>;
    // …
}
```

Each entry is a core package with three differences:

- **Its source** is an `Archive`: any source but inline text, with `sha256`
  and `transform`, and no placement. You place it.
- **Its own keys** are `E`, read beside the package's keys. An unknown key is
  still refused.
- **Its `files`** keys are relative paths, below a folder you choose, such
  as `boot.dol` for `apps/nintendont/boot.dol`.

`post`, `check` and `collisions` work as in any package. So does `files`
alone, with no archive.

### The keys type

```rust
/// An app's keys, besides a package's.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[schemars(rename = "App")]
pub struct AppKeys {
    /// The archive's folder that becomes the app's folder.
    pub folder: Option<FolderGlob>,
}
```

- Doc comments become the schema's descriptions, which editors show.
- The `rename` names your packages in the schema: `$defs/App`. Without it,
  the name is the type's, `AppKeys`.
- Do not use `#[serde(flatten)]` in it: parmentier finds its keys through the
  fields serde reads, and a flattened field hides them.
- With no keys of your own, use `parmentier_core::recipe::keyed::NoKeys`.
  Its schema name is `Package`, the core's, so add a renamed empty struct
  instead if you want your own name.

### Planning each package

`PlanCx::package` plans one entry. You give the placement of its archive,
and the folder its `files` go below:

```rust
fn plan(apps: &Packages<AppKeys>, cx: &mut PlanCx<'_>) -> Result<Vec<PackagePlan>> {
    apps.iter()
        .map(|app| {
            let root = DirPath::try_from(format!("/apps/{}/", app.key))
                .map_err(|error| ErrorKind::Recipe(error.to_string()))?;
            let place = AppFolder { root: root.clone(), folder: app.value.keys.folder.clone() };
            cx.package(app, place, &root)
        })
        .collect()
}
```

`app.key` is the package's name, `app.value` the package, and
`app.value.keys` your keys. Check here what the types cannot say, such as
"`folder` needs an archive".

### The placement: `Place`

```rust
pub trait Place: Debug + Send + Sync {
    fn place(&self, listing: &Listing) -> Result<Listing, String>;
    fn check(&self, _tree: &Tree) -> Result<(), String> { Ok(()) }
    fn describe(&self) -> serde_json::Value;
}
```

- **`place`** gets the archive's listing: its files and folders, sorted, with
  paths inside the archive. It returns a listing whose paths are paths in
  the tree. Keep a member's `blob` and `mode`: the archive is listed, not
  read, and the bytes are copied only when the tree is written. Return an
  error for an archive that does not fit, such as "the archive holds no
  boot.dol or boot.elf". A `transform` hook on the source runs before
  `place`, on the names.
- **`check`** runs once every hook has run, after the package's own `check`
  hook. It sees the final tree. Use it for rules the hooks could break, such
  as "`apps/x/` holds `boot.dol`". It runs for a package with `files` only,
  too.
- **`describe`** returns everything that decides where files go, as JSON. It
  is part of the build identity, so two builds with the same identity place
  the same files. Leave something out and a change to it goes unseen.

Paths: `TreePath` is a path in the tree, `DirPath` a folder. `join`, `strip`,
`prefix`, `name` and `names` cover most needs. `Tree::file(path)` finds a
file, ignoring case on FAT profiles.

## Settings that are not packages

Some keys are a few settings that become files, such as wiiform's
`bootmii`. Use any type, and `PlanCx::files` for the package:

```rust
impl Generator for Motd {
    const KEY: &'static str = "motd";
    type Settings = String;

    fn plan(text: &String, cx: &mut PlanCx<'_>) -> Result<Vec<PackagePlan>> {
        let name = Name::try_from("motd".to_owned())?;     // map the error to ErrorKind::Recipe
        let to = FilePath::try_from("/motd.txt".to_owned())?;
        let source = Source::Inline { inline: text.clone(), newline: Newline::Crlf, transform: None };
        Ok(vec![cx.files(&name, &[(to, source)])?])
    }
}
```

`Source` is any `files` source: inline text or bytes, a local path, a URL, a
GitHub asset or file. The paths are checked against the target's profile.

## Files computed from others: `Derive`

Some files are made from what was downloaded, such as a memory card
gathered from save files. List the sources it reads, and give a `Derive`
that makes the files from their bytes:

```rust
pub trait Derive: Debug + Send + Sync {
    fn derive(&self, inputs: &[Vec<u8>]) -> Result<Derived, String>;
    fn check(&self, _tree: &Tree) -> Result<(), String> { Ok(()) }
    fn describe(&self) -> serde_json::Value;
}

// in plan:
Ok(vec![cx.derived(&name, &sources, MemoryCard { blocks: 59 })?])
```

- **The inputs** are fetched and checked as any source is, and a `member` or
  `transform` applies. `derive` gets their bytes whole, in the order given,
  so keep them small: save files, not disc images.
- **`Derived`** holds the files, each a `FilePath` and its bytes, and the
  folders the tree must hold even when empty. They follow the target's
  collision policy, after the package's other files. An `Err` stops the
  build, with the package's place before it.
- **`check`**, optional, sees the final tree, as `Place`'s does.
- **`describe`** is part of the build identity, as for `Place`, with each
  input's SHA-256. Same identity, same bytes: `derive` must not read the
  clock or anything outside its inputs.

## Rules for every Generator

- **Names are unique in a target.** A package of yours named like one of
  `packages` stops the planning. Name generated packages after their key.
- **Order.** `packages` are placed first, then each Generator's packages in
  the order the recipe writes their keys. Order only shows in collisions,
  which follow the target's policy.
- **Pure planning.** No I/O in `plan`, `place`, `check`, `derive` or `describe`, and no
  clock or randomness: the same recipe must give the same tree.

## Testing

`examples/apps-generator/tests/apps.rs` shows the three tests worth having:

1. **A full build**: a recipe with your key, built offline from local files
   into a temporary folder, and the files it holds.
2. **Errors**: what your `place`, `check` and `plan` refuse, with the place
   parmentier prints, and an error inside your key naming its line.
3. **The schema**: recipes your parser accepts and refuses, run through
   `json_schema_with::<G>()` with the `jsonschema` crate. Both must agree on
   every one.

To see the schema, run your command's `schema`.
`cargo run -p apps-generator -- schema` does that for `apps`, through the
example's own command, `apps-parm`. Its tests in `tests/command.rs` run that
command as a user would.
