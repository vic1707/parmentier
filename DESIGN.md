# kitbash design

kitbash builds a directory tree from a recipe. The tree can be an SD card, a
USB drive, a release bundle, or anything else. The recipe lists files and where
they come from. kitbash fetches each file, checks it against its SHA-256,
places it, lets sandboxed Luau hooks adjust the result, and publishes the tree
in one atomic rename. Two builds from the same recipe and the same lock give
byte-identical trees.

The core holds no console-specific code. Console rules, such as wiiform's
`apps`, plug in through the `Generator` trait.

This document is milestone M0. It has no code. Open questions are at the end:
each needs an answer before M1.

## Contents

1. [Decisions already made](#1-decisions-already-made)
2. [The recipe](#2-the-recipe)
3. [The typed model and the schema](#3-the-typed-model-and-the-schema)
4. [The phase pipeline](#4-the-phase-pipeline)
5. [Module map](#5-module-map)
6. [Archives](#6-archives)
7. [The cache](#7-the-cache)
8. [Collisions and filesystem profiles](#8-collisions-and-filesystem-profiles)
9. [Publishing and determinism](#9-publishing-and-determinism)
10. [Hooks](#10-hooks)
11. [The Generator trait](#11-the-generator-trait)
12. [Errors](#12-errors)
13. [Command line](#13-command-line)
14. [Security summary](#14-security-summary)
15. [Dependencies](#15-dependencies)
16. [Tests](#16-tests)
17. [M3 design notes](#17-m3-design-notes)
18. [Open questions](#18-open-questions)

## 1. Decisions already made

| Topic        | Decision                                                                                                                                                                                                                                                              |
| ------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| License      | 0BSD. Every source file starts with `// SPDX-License-Identifier: 0BSD`. Code ported from wiiform is relicensed by its author.                                                                                                                                         |
| Platforms    | Linux and macOS in v1. Everything that differs by OS sits in `sys/` (`sys/unix.rs`). Windows is added later as `sys/windows.rs`, without touching other modules.                                                                                                      |
| Workspace    | `kitbash-core` is the library: no clap, no process exit, no printing. `kitbash` is the CLI. wiiform will depend on `kitbash-core`.                                                                                                                                    |
| Phases       | Parse, plan, fetch, place, hooks, validate, publish. Each phase is a function from one data type to the next. Nothing fetches while deserializing: no thread-local `Scope`, unlike wiiform.                                                                           |
| Example test | `examples/switch-basic.yaml` pins real releases with real hashes. Its test seeds a temporary cache with small synthetic archives stored under those real hashes, then builds with `--offline`. The cache trusts a blob's name (see [The cache](#7-the-cache) and Q5). |
| Edition      | Rust 2024, as wiiform. The minimum Rust version is whatever mlua 0.12 needs.                                                                                                                                                                                          |

## 2. The recipe

A recipe is one YAML document. YAML anchors are allowed. Merge keys (`<<`),
custom tags and multiple documents are not, as in wiiform's `yaml.rs`.

### 2.1 Top level

```yaml
kitbash: 1 # format version, required; only 1 exists
modules: # optional; Luau modules hooks may `require`
  <name>: <source>
targets: # required; at least one
  <name>: <target>
```

A target name is lower-case ASCII letters, digits, `-` and `_`. It names the
output folder when a build has several targets.

### 2.2 Targets

```yaml
targets:
  sd:
    profile: fat32 # fat32 | exfat | posix; required
    collisions: overwrite # overwrite (default) | keep_first | error
    entries: […] # the files, applied in order
    hooks: # optional
      generate: [<hook>, …]
      post_place: [<hook>, …]
      pre_publish: [<hook>, …]
    # A key registered by a Generator also goes here, such as `apps:`.
```

`profile` has no default. A card that will be read as FAT32 must say so, or
the 4 GiB check would be silently skipped.

### 2.3 Entries

An entry has one source, at most one `sha256`, at most one `member`, exactly
one placement op, an optional `transform` hook, and an optional `name`. The
`name` labels the entry in errors and notices. Without it, an entry is named by
its index and its source, such as `entries[3] (github CTCaer/hekate v6.5.6)`.

### 2.4 Sources

| Key           | Value                                        | `sha256`                                               | `member` allowed |
| ------------- | -------------------------------------------- | ------------------------------------------------------ | ---------------- |
| `path`        | Local path, relative to the recipe's folder  | Optional; checked when given                           | Yes              |
| `url`         | HTTPS URL                                    | **Required**                                           | Yes              |
| `inline`      | The file, base64                             | Optional                                               | Yes              |
| `inline_xz`   | The file xz-compressed, then base64          | Optional; covers the decompressed file                 | Yes              |
| `text`        | UTF-8 text                                   | Optional; covers the final bytes, after `newline`      | No               |
| `github`      | `{repo, tag, asset}`, a release asset        | Required only when the release publishes no digest     | Yes              |
| `github_file` | `{repo, commit, path, branch?}`, a repo file | Optional; the commit's git blob hash is always checked | Yes              |

When `sha256` is given, it must match. When GitHub publishes a digest and the
recipe gives a `sha256` too, the two must agree. With `member`, `sha256` is the
archive's hash, not the member's.

When a hash does not match, the error shows both hashes. A URL without a
version, such as a guide's `hekate_ipl.ini`, changes upstream without notice.
The user then has to read the new hash to update the recipe.

**path**

```yaml
- path: vendor/bootlogos.zip
  unpack: /bootloader/
```

A `path` must lead to a regular file, opened without blocking (FIFOs and
devices are refused, as wiiform's `open_regular_file` does). It may leave the
recipe's folder: the recipe's author runs the build.

**url**

```yaml
- url: https://nintendohomebrew.com/assets/emummc.txt
  sha256: 51c031bbde08df34bd8ebc859b9bb8b635cd406d9fb57f83f17b25b88fdc04b1
  to: /emummc/emummc.txt
```

**inline** and **inline_xz**

```yaml
- inline: SGVsbG8K
  to: /hello.txt
- inline_xz: /Td6WFoAAATm1rRGAgAhARYAAAB0L+Wj… # xz -c FILE | base64
  sha256: …
  member: payload.bin # the decompressed file is an archive
  to: /bootloader/payloads/payload.bin
```

Whitespace inside the base64 is ignored, as in wiiform.

**text**

```yaml
- text: |
    [config]
    autoboot=0
    bootwait=3
  newline: crlf # lf (default) | crlf
  to: /bootloader/hekate_ipl.ini
```

YAML's block chomping indicator controls the trailing newlines. kitbash adds
no option for them:

| Indicator | Trailing newlines                    |
| --------- | ------------------------------------ |
| `\|`      | Exactly one                          |
| `\|-`     | None                                 |
| `\|+`     | All the blank lines at the end, kept |

`newline: crlf` turns every LF into CRLF after YAML is read. The `sha256`, when
given, covers the bytes after that. There is no templating. A file whose
content depends on other files comes from a `generate` hook.

**github**

```yaml
- github:
    repo: Atmosphere-NX/Atmosphere
    tag: 1.12.3
    asset: "atmosphere-*+hbmenu-3.6.1.zip"
  unpack: /
```

`asset` is a file name or a glob. The glob must match exactly one asset of the
release, or the build stops. Release asset names often hold a commit hash, such
as `atmosphere-1.12.3-master-5a18bc2f0+hbl-2.4.5+hbmenu-3.6.1.zip`. A glob lets
a tool like Renovate update `tag` alone. The glob can also state what a release
must bundle, as `+hbmenu-3.6.1` does above. The release metadata is fetched
once per repository and tag in a build, not once per asset. Without a lock
(M3), the matched name and its digest are only known online.

`repo` is `owner/name` and `tag` is a plain name, as wiiform's `plain` rule
checks. M1 refuses floating tags such as `latest` (Q9).

**github_file**

```yaml
- github_file:
    repo: CTCaer/hekate
    commit: 0123456789abcdef0123456789abcdef01234567
    path: res/hekate_ipl_template.ini
    branch: master # optional; checked with one more request
  to: /bootloader/hekate_ipl.ini
```

`commit` is the full 40-digit hash, since a branch, tag or short hash could
move. kitbash lists the commit's tree through the GitHub API (one request per
commit) and checks the download against the git blob hash and size that the
commit records. This is ported from wiiform's `github.rs` (`RepoFile::find`,
`BlobCheck`). The file comes from the commit even when `branch` is given.

### 2.5 Placement ops

Each entry has exactly one of these.

**to**: copy the file (or the chosen `member`) to a file path. The root is not
a file path, so `to: /` is refused when the recipe is read.

```yaml
- github:
    {
      repo: meganukebmp/Switch_90DNS_tester,
      tag: v1.1.0,
      asset: Switch_90DNS_tester.nro,
    }
  to: /switch/Switch_90DNS_tester.nro
```

**unpack**: unpack the whole archive into a folder.

```yaml
- github: { repo: impeeza/sys-patch, tag: v1.6.3.0, asset: "sys-patch-*.zip" }
  unpack: /
```

**extract**: a map from globs over the archive's paths to folders. This is
ported from wiiform's `device/extract.rs`. A matching file loses the folders the
glob names before its `**`, or every folder when there is no `**`, and keeps
the rest. A file no glob matches is left out. A glob matching nothing, or a
file matching two globs, is an error.

```yaml
- github: { repo: NaGaa95/sphaira, tag: 1.1.4, asset: sphaira.zip }
  extract:
    "switch/**": /switch/ # switch/sphaira/sphaira.nro → /switch/sphaira/sphaira.nro
    "config/**": /config/ # nx2/… matches nothing and is left out
```

**folder**: a glob over the archive's folders. It must match exactly one
folder, and that folder's contents land in `to`. This is ported from wiiform's
`device/app/folder.rs`.

```yaml
- path: vendor/some-pack.zip
  folder: { from: "*/switch/tool", to: /switch/tool/ }
```

`unpack`, `extract` and `folder` need an archive: a zip or a RAR. A `text`
source and an entry with `member` only take `to`.

### 2.6 Hooks in the recipe

A hook is a script, which is any source, plus optional `with` parameters:

```yaml
transform:
  script: { path: hooks/patch.luau }
  with: { offset: 16 }
```

A script from a `url` needs its `sha256`, like any other `url` source. Scripts
are cached and verified like any other file. `transform` sits on an entry. The
three other hook points sit under the target's `hooks`.

`modules` declares the only names `require` may load:

```yaml
modules:
  ini: { github_file: { repo: me/luau-libs, commit: …, path: ini.luau } }
```

### 2.7 A worked example: `examples/switch-basic.yaml`

This example is shaped after a real Switch card. The hashes of the `url`
entries are real. The `github` entries use the digests that GitHub publishes,
so they need no `sha256`.

```yaml
kitbash: 1
targets:
  sd:
    profile: fat32
    collisions: error
    entries:
      - name: atmosphere
        github:
          {
            repo: Atmosphere-NX/Atmosphere,
            tag: 1.12.3,
            asset: "atmosphere-*+hbl-2.4.5+hbmenu-3.6.1.zip",
          }
        unpack: /
      - name: fusee
        github:
          { repo: Atmosphere-NX/Atmosphere, tag: 1.12.3, asset: fusee.bin }
        to: /bootloader/payloads/fusee.bin
      - name: hekate
        github:
          {
            repo: CTCaer/hekate,
            tag: v6.5.6,
            asset: "hekate_ctcaer_*_Nyx_1.9.5.zip",
          }
        unpack: /
      - name: hekate_ipl.ini
        url: https://switch.hacks.guide/files/emu/hekate_ipl.ini
        sha256: 08f1a17a588caabd06cddb7d6342284589ddba253e23745ab03a27c3e2ec4685
        to: /bootloader/hekate_ipl.ini
      - name: emummc.txt
        url: https://nintendohomebrew.com/assets/emummc.txt
        sha256: 51c031bbde08df34bd8ebc859b9bb8b635cd406d9fb57f83f17b25b88fdc04b1
        to: /atmosphere/hosts/emummc.txt
      - name: bootlogos
        url: https://switch.hacks.guide/files/bootlogos.zip
        sha256: f012711e9c027d5aef4110eeab44d073b57817841c9b0331d720e14fd554b423
        unpack: /
      - name: sphaira
        github: { repo: NaGaa95/sphaira, tag: 1.1.4, asset: sphaira.zip }
        extract: { "switch/**": /switch/, "config/**": /config/ }
      - name: sys-patch
        github:
          { repo: impeeza/sys-patch, tag: v1.6.3.0, asset: "sys-patch-*.zip" }
        unpack: /
    hooks:
      post_place:
        - script:
            text: |
              -- sphaira replaces hbmenu; Atmosphère's hbmenu is kept as a backup.
              tree:rename("hbmenu.nro", "switch/hbmenu_backup.nro")
              tree:write("hbmenu.nro", tree:read("switch/sphaira/sphaira.nro"))
```

The exact files of `hekate_ipl.ini`, `emummc.txt` and `bootlogos.zip` go where
the guide says. The paths above are placeholders until M1 checks them. The
extra file that sys-patch's README asks for will be a `text` entry once it is
named (Q12).

### 2.8 Working with Renovate

The recipe keeps each version in one plain YAML value, so a Renovate regex
manager can update it from a comment, as in:

```yaml
# renovate: datasource=github-releases depName=CTCaer/hekate
- github:
    { repo: CTCaer/hekate, tag: v6.5.6, asset: "hekate_ctcaer_*_Nyx_*.zip" }
```

A `github` entry with no `sha256` and an asset glob needs nothing else changed.
A `url` entry pinned by `sha256` fails on purpose when upstream changes, and its
error shows the new hash. M3's lockfile adds `kitbash update`, which does the
same job without Renovate.

## 3. The typed model and the schema

### 3.1 Exact types

Every rule a type can carry lives in a type, so the rest of the code never
checks it again:

| Type                       | Rule                                                                                       | Origin                                 |
| -------------------------- | ------------------------------------------------------------------------------------------ | -------------------------------------- |
| `Sha256`                   | 32 bytes, from 64 hex digits                                                               | wiiform `wad/sha256.rs`                |
| `Commit`                   | 20 bytes, from 40 hex digits; the error explains why branches and short hashes are refused | wiiform `github.rs`                    |
| `RepoName`                 | `owner/name`, each part "plain"                                                            | wiiform `github.rs` (`plain`)          |
| `Tag`                      | A plain name                                                                               | wiiform `github.rs`                    |
| `AssetPattern`             | A plain name or a glob of plain names, compiled when read                                  | New                                    |
| `RepoPath`                 | `/`-separated names, each non-empty, not `.` or `..`, with no control characters           | wiiform `github.rs` (`name_part`)      |
| `HttpsUrl`                 | `https`, a host, no user, no password, no fragment                                         | wiiform `wad/https.rs` (`allowed_url`) |
| `TreePath`                 | A relative path in the tree (see [8.2](#82-paths))                                         | wiiform `device/card_path.rs`          |
| `FilePath`                 | A `TreePath` that is not the root                                                          | New                                    |
| `DirPath`                  | A `TreePath`, root allowed                                                                 | New                                    |
| `GlobPattern`              | A compiled `globset` glob with `literal_separator`                                         | wiiform `device/extract.rs`            |
| `TargetName`, `ModuleName` | Lower-case ASCII identifiers                                                               | New                                    |

Each source is an enum variant holding only its own fields. A `url` variant
holds a `Sha256`, not an `Option<Sha256>`. A `text` variant holds its newline
mode and has no `member`. Entries are an enum over "file source with any op"
and "text source with `to`":

```rust
pub enum Entry {
    File { source: FileSource, member: Option<RepoPath>, op: Op, transform: Option<Hook>, name: Option<String> },
    Text { text: Text, sha256: Option<Sha256>, to: FilePath, transform: Option<Hook>, name: Option<String> },
}
pub enum FileSource {
    Path { path: PathBuf, sha256: Option<Sha256> },
    Url { url: HttpsUrl, sha256: Sha256 },
    Inline { bytes: Vec<u8>, sha256: Option<Sha256> },
    InlineXz { compressed: Vec<u8>, sha256: Option<Sha256> },
    Github { repo: RepoName, tag: Tag, asset: AssetPattern, sha256: Option<Sha256> },
    GithubFile { repo: RepoName, commit: Commit, path: RepoPath, branch: Option<RepoPath>, sha256: Option<Sha256> },
}
pub enum Op { To(FilePath), Unpack(DirPath), Extract(Extract), Folder(Folder), Custom(Arc<dyn Place>) }
```

`Op::Custom` exists only in entries a Generator makes. A recipe cannot spell it.

### 3.2 From YAML to types

wiiform puts `#[serde(flatten)]` beside `deny_unknown_fields` and collects
unknown keys by hand. kitbash avoids `flatten` entirely:

1. serde-saphyr reads each entry into a `RawEntry`. A `RawEntry` lists every
   possible key as an `Option`, with `deny_unknown_fields`. Each value is
   wrapped in `serde_saphyr::Spanned`, so its line and column are known.
2. `TryFrom<RawEntry> for Entry` checks the combinations. Its errors name the
   key and its line: "line 14: `newline` only applies to a `text` source", or
   "line 9: give exactly one of `to`, `unpack`, `extract`, `folder`".

This step is pure. It reads no file and opens no connection.

### 3.3 The schema

The JSON Schema comes from the typed model through `schemars`. One transform,
which generalizes wiiform's `schema::sha256_for_url`, emits each entry as a
`oneOf`:

- one branch per source, listing only that source's keys, with
  `additionalProperties: false`;
- in each branch, a `oneOf` over the ops that source allows;
- `required: [sha256]` on the `url` branch.

Two rules stay outside the schema, because only the network knows them: a
`github` asset's need for `sha256`, and a glob matching exactly one asset.

`kitbash schema` prints the schema. `schema/kitbash.schema.json` is committed.
Two tests guard it:

- **Staleness**: the committed file equals the generated one, as in wiiform.
- **Agreement**: a corpus of accepted and refused recipes goes through both the
  parser and the `jsonschema` validator. Wherever the schema can state a rule,
  both must agree. Each corpus file says which rule it tests.

With Generators registered, the schema is generated at run time from the
`Registry`. Each Generator adds its key's fragment to the target.

## 4. The phase pipeline

```
YAML ──parse──▶ Recipe ──plan──▶ Plan ──fetch──▶ Fetched ──place──▶ Tree
                                                                     │
          OUT ◀──publish── Staged ◀──materialize── Tree ◀──validate── hooks
```

`kitbash check` runs parse and plan only. It opens no connection.

| Phase       | Input → output                 | I/O                       | What it does                                                                                                                                                                                                                                      |
| ----------- | ------------------------------ | ------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| parse       | `&str`, `&Registry` → `Recipe` | None                      | YAML to types. Every error has a line.                                                                                                                                                                                                            |
| plan        | `Recipe`, `&Context` → `Plan`  | Reads local metadata only | Resolves relative paths. Checks that `path` sources exist and are regular files. Checks that the output does not exist. Hands Generator keys to their `Generator::plan`. Turns sources into deduplicated fetch jobs. Computes the build identity. |
| fetch       | `&Plan` → `Fetched`            | Network, cache            | Runs the jobs on a small pool of scoped threads. Streams every download into the cache, hashing as it copies. Checks every hash. Decompresses `inline_xz`. Runs `transform` hooks.                                                                |
| place       | `&Plan`, `&Fetched` → `Tree`   | Reads archives            | Lists archives. Applies each op in recipe order to a virtual tree. Applies the collision policy on every insert.                                                                                                                                  |
| hooks       | `Tree` → `Tree`                | Cache, for new blobs      | Runs `generate` (its files go through the collision policy), then `post_place`, then `pre_publish`. Runs each Generator's `Place::check`.                                                                                                         |
| validate    | `&Tree`, profile → `()`        | None                      | Path rules, file versus folder conflicts, and size limits of the profile.                                                                                                                                                                         |
| materialize | `&Tree` → `Staged`             | Writes the staging folder | Writes the tree, in sorted order, to a staging folder beside the output.                                                                                                                                                                          |
| publish     | `Staged` → `()`                | One rename                | Renames the staging folder to the output, refusing to replace anything.                                                                                                                                                                           |

The brief lists validate before publish. kitbash also writes the tree between
them, so nothing reaches disk until the tree is known to be valid.

### 4.1 Data types

```rust
pub struct Plan {
    pub identity: Sha256,                       // see 4.2
    pub jobs: BTreeMap<JobKey, FetchJob>,       // deduplicated sources
    pub modules: BTreeMap<ModuleName, JobKey>,
    pub targets: Vec<TargetPlan>,               // recipe order
}
pub struct TargetPlan {
    pub name: TargetName,
    pub profile: Profile,
    pub collisions: Collisions,
    pub ops: Vec<PlannedOp>,                    // recipe order, Generators' ops after the entries
    pub hooks: TargetHooks,
}
pub struct PlannedOp { pub at: Location, pub input: JobKey, pub member: Option<RepoPath>, pub transform: Option<HookRef>, pub op: Op }
pub enum JobKey { Path(PathBuf), Url(HttpsUrl, Sha256), Inline(Sha256), Github(RepoName, Tag, AssetPattern), GithubFile(RepoName, Commit, RepoPath) }

pub struct Fetched { pub blobs: BTreeMap<JobKey, Verified> }   // Verified = Blob + its Sha256
pub struct Tree {
    files: BTreeMap<FoldedPath, Node>,          // the key folds case when the profile does
    folders: BTreeSet<FoldedPath>,
    notices: Vec<Notice>,
}
pub struct Node { pub path: TreePath, pub blob: Blob, pub origin: Location }
pub enum Blob { File { path: PathBuf, size: u64 }, ZipMember { archive: PathBuf, index: usize, size: u64 } }
```

`Blob` and `Hashed` are ported from wiiform's `blob.rs`. A blob never sits whole
in memory. A file can be larger than the building machine's memory.

The library never prints. It reports progress and notices through an
`Observer` trait, which the CLI implements.

### 4.2 Build identity

The identity is the SHA-256 of a canonical JSON form of the plan, after fetch
has resolved every hash. It covers each source's final hash and each op, each
target's profile and collision policy, and each hook's identity (its script's
hash, its `with` values in canonical JSON, and the hashes of the declared
modules). The identity stands in for "the lock hash" until M3 adds a lockfile.
It seeds `math.random`.

### 4.3 Offline builds

With `--offline`, every job must already be in the cache:

- `path`, `inline`, `inline_xz` and `text` need nothing.
- `url` needs its blob, found by its `sha256`.
- `github` needs a `sha256` in the recipe (or, in M3, the lock) and its blob.
  An asset glob cannot be resolved offline without the lock.
- `github_file` needs its blob and a record in the cache saying the blob was
  checked against that commit (see [The cache](#7-the-cache)).

`kitbash check` never needs any of these. It never fetches.

## 5. Module map

`kitbash-core/src`:

| Module             | Origin                                                                                                                                                              |
| ------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `lib.rs`           | New. The public API: `parse`, `plan`, `fetch`, `build`, `check`, `schema`, `Registry`, `Context`.                                                                   |
| `error.rs`         | New. `thiserror` types and `Location`.                                                                                                                              |
| `yaml.rs`          | Ported from `yaml.rs`: the serde-saphyr options and budget.                                                                                                         |
| `recipe/mod.rs`    | New: `Recipe`, `Target`, `Entry`.                                                                                                                                   |
| `recipe/raw.rs`    | New: `RawEntry` and its `TryFrom`.                                                                                                                                  |
| `recipe/source.rs` | Ported from `source.rs` (the `Source` enum, its `Display`, `base64`) and `github.rs` (`Asset`, `RepoFile`, `Commit`, `plain`, `name_part`).                         |
| `recipe/path.rs`   | Ported from `device/card_path.rs` (`CardPath` becomes `TreePath`). The character rules move to `profile.rs`.                                                        |
| `recipe/op.rs`     | Ported from `device/bundle.rs` (`Placement`), `device/extract.rs` (`Extract`) and `device/app/folder.rs` (`Folder`).                                                |
| `recipe/hook.rs`   | New: hook declarations.                                                                                                                                             |
| `schema.rs`        | Ported idea from `schema.rs` (`sha256_for_url`), generalized.                                                                                                       |
| `plan.rs`          | New.                                                                                                                                                                |
| `fetch/mod.rs`     | Ported from `source.rs` (`stage`, `expected_sha256`), rewritten as jobs.                                                                                            |
| `fetch/http.rs`    | Ported from `wad/https.rs` (`CLIENT`, `allowed_url`, `fetch`, `download`). New: a `Transport` setting for extra root certificates and API base URLs, used by tests. |
| `fetch/github.rs`  | Ported from `github.rs` (`find`, `RepoFile::find`, `check_branch`, `tree`, `BlobCheck`). New: asset globs, one metadata request per release.                        |
| `fetch/inline.rs`  | Ported from `source.rs` (`unxz`).                                                                                                                                   |
| `fetch/text.rs`    | New.                                                                                                                                                                |
| `cache.rs`         | Ported from `source.rs` (`store`, `stored`, `Pending`). New: layout, sidecars, `gc`.                                                                                |
| `hash.rs`          | Ported from `blob.rs` (`Hashed`) and `wad/sha256.rs` (`Sha256`).                                                                                                    |
| `blob.rs`          | Ported from `blob.rs` (`Blob`).                                                                                                                                     |
| `files.rs`         | Ported from `files.rs` (`open_regular_file`, `read_bounded`).                                                                                                       |
| `archive.rs`       | Ported from `archive.rs` (`Format`, `members`, `Names`, `zip_list`, `rar_files`, `Shared`). New: path checks, symlink refusal, limits, empty folders kept.          |
| `place/mod.rs`     | New: applies the ops.                                                                                                                                               |
| `place/tree.rs`    | New: the virtual `Tree`. The collision logic is ported from `device.rs` (`Collisions`, `resolve`).                                                                  |
| `profile.rs`       | New. The size rule is ported from `device.rs` (`check_fat32`), the character rules from `device/card_path.rs` (`parse`).                                            |
| `generator.rs`     | New, modelled on `device.rs` (`Kind`: `files`, `named_folders`, `made_folders`).                                                                                    |
| `hooks/mod.rs`     | New (M2): runs each hook point.                                                                                                                                     |
| `hooks/sandbox.rs` | New (M2): the Luau state, its limits and globals.                                                                                                                   |
| `hooks/api.rs`     | New (M2): `tree`, `log`, `sha256`, `require`.                                                                                                                       |
| `hooks/codec.rs`   | New (M2): `json`, `yaml` and `ini`.                                                                                                                                 |
| `materialize.rs`   | Ported from wiiform-cli `workflow.rs` (`write_tree`, `write_blob`).                                                                                                 |
| `publish.rs`       | Ported from wiiform-cli `workflow.rs` (`publish`, `validate_output`).                                                                                               |
| `sys/unix.rs`      | Ported from `files.rs` (the `O_NONBLOCK` open) and wiiform-cli `workflow.rs` (`renameat_with` and `NOREPLACE`).                                                     |

`kitbash/src` (the CLI): `main.rs` and `cli.rs`. Both are new: clap, anyhow,
printing, exit codes.

`examples/apps-generator`: a crate that ports wiiform's `device/app.rs`
(`App`, `app_folder`, `with_boot_file`) as a `Generator`. It is not part of the
core.

Left in wiiform: `device/app.rs`, `device/bootmii.rs`, `device/rvloader.rs`,
`nand/*`, `save/*`, `wad.rs`, and `defaults.rs`.

## 6. Archives

kitbash reads zip and RAR archives (RAR 1.3 to 7), told apart by their first
bytes, as wiiform's `archive.rs` does. A zip may start with a self-extracting
stub.

Kept from wiiform:

- `__MACOSX/` and `._*` files are left out.
- A path listed twice is an error. An archive with no files is an error.
- Encrypted, linked and multi-volume RAR members are refused.
- A solid RAR is unpacked into the cache, since its files depend on each
  other. Zip members are read in place.
- RAR names made on DOS or Windows use `\`. It becomes `/`.

New:

- **Paths**: every member path is parsed as a `TreePath` before anything is
  written. Absolute paths, `..`, empty parts, drive letters (`C:`) and NUL are
  refused. This stops zip-slip. A zip name with `\` becomes `/`, as for RAR.
- **Links**: a zip entry whose Unix mode is a symbolic link, or any RAR
  redirection, is refused. wiiform already refuses both. kitbash adds a test
  for each.
- **Limits**: each member, and the archive's total, are counted while they are
  copied. The size an archive claims is never trusted. The defaults are 8 GiB
  per member and 32 GiB per archive (Q7).
- **Empty files** are kept. Atmosphère's `boot2.flag` is one. wiiform refuses
  an empty `member`. kitbash does not.
- **Folders**: `unpack` keeps the archive's empty folders, such as
  `atmosphere/flags/`, so the tree matches the archive. `extract` and `folder`
  keep the empty folders under what they select.

`transform` on an archive entry receives the listing and returns the names to
keep. It can only drop files. Renaming is done by the ops.

## 7. The cache

`KITBASH_CACHE` names the cache folder. Without it, a fresh folder is made for
the build and removed at the end. Both cases work the same way.

```
$KITBASH_CACHE/
  blobs/ab/abcdef…            files, by SHA-256, the first byte as a folder
  partial/                     files being written; same filesystem as blobs/
  rar/<archive sha256>.json    the members of an unpacked solid RAR → their blobs
  github/trees/<owner>/<name>/<commit>.json   a commit's file list; never changes
  github/checked/<owner>/<name>/<commit>/<sha256 of path>   the blob a github_file check approved
  used/<sha256>                an empty stamp, touched each time a build uses a blob
```

A blob is written to `partial/` first, hashed while it is written, checked,
synced and then renamed into `blobs/`. An interrupted download never leaves a
blob under a name a later build would trust. This is wiiform's `Pending`.

A blob is trusted by its name. It is not hashed again on each use (Q5). The
cache is treated as part of the building machine.

Release metadata is not cached, since a release can change. Commit trees are
cached, since a commit cannot.

`kitbash cache path` prints the cache folder. `kitbash cache gc` removes
partial files, and blobs whose `used` stamp is older than 30 days (Q6).

## 8. Collisions and filesystem profiles

### 8.1 Collisions

When two entries write the same path, the target's `collisions` policy
decides. The entries are taken in recipe order. This is wiiform's `Collisions`:

| Policy       | Result                                                                    |
| ------------ | ------------------------------------------------------------------------- |
| `overwrite`  | The later file replaces the earlier one. A notice names both.             |
| `keep_first` | The earlier file stays. A notice names the ignored one.                   |
| `error`      | Two different files at one path stop the build. Identical files are fine. |

Whether two paths are "the same" depends on the profile: `fat32` and `exfat`
ignore case, `posix` does not. A path that is both a file and a folder is
always an error. Files from `generate` hooks and Generators go through the
same policy, after the entries. `post_place` and `pre_publish` write directly:
their writes are explicit.

### 8.2 Paths

A `TreePath` is a list of names. Every profile shares these rules:

- A leading `/` means the root. A trailing `/` is accepted on folders.
- No empty name, no `.`, no `..`, no NUL, no `\`.

Each profile then adds its own:

| Rule                                  | `fat32`                           | `exfat`            | `posix`   |
| ------------------------------------- | --------------------------------- | ------------------ | --------- |
| Case                                  | Ignored                           | Ignored            | Kept      |
| Forbidden characters                  | Control characters and `"*:<>?\|` | Same as fat32      | None more |
| Name length                           | 255 UTF-16 units                  | 255 UTF-16 units   | 255 bytes |
| Largest file                          | 4 GiB − 1                         | No practical limit | No limit  |
| Reserved names, trailing dot or space | Q8                                | Q8                 | Allowed   |

Paths a recipe names are checked against the profile when the plan is made.
Paths from archives and hooks are checked in validate.

## 9. Publishing and determinism

### 9.1 Publishing

- The output folder must not exist. The plan checks this early.
  The final rename checks it again, refusing to replace anything.
- The staging folder is made beside the output, as `.kitbash-<random>`, so the
  rename stays on one filesystem.
- Files are written in sorted order and synced. Then the staging folder is
  synced and renamed with `NOREPLACE` (`renameat2` on Linux, `renameatx_np`
  on macOS, both through rustix). This is wiiform-cli's `publish`.
- On any error, the staging folder is removed and the output does not exist.
- With one target, or with `--target NAME`, the output is that target's tree.
  With several targets, the output holds one folder per target, named after it.
  Either way, one rename publishes everything.

### 9.2 Determinism

- Every map and set is a `BTreeMap` or `BTreeSet`. Archives are listed in a
  sorted order. Folders are written in sorted order.
- No timestamp, user name, host name or absolute path reaches the output.
- Files are written `0644` and folders `0755` (Q3).
- Every file's and folder's modification time is set to one fixed time (Q4).
- Hooks see no clock. `math.random` is seeded from the build identity.
  `json`, `yaml` and `ini` encoders sort their keys.
- A test builds the same recipe twice into two folders and compares the paths,
  the bytes, the modes and the times.

## 10. Hooks

Hooks arrive in M2. They use `mlua` 0.12 with the `luau` and `serde` features.

### 10.1 Hook points

| Hook          | Runs                                 | Receives                                                 | Returns or does                                                                        |
| ------------- | ------------------------------------ | -------------------------------------------------------- | -------------------------------------------------------------------------------------- |
| `transform`   | After fetch and verify, before place | The bytes, or for an archive op the listing, plus `with` | New bytes, or the list of names to keep                                                |
| `generate`    | After place                          | A read-only `tree`, plus `with`                          | `{ [path] = bytes }`. These files go through the collision policy.                     |
| `post_place`  | After collisions are settled         | A read-write `tree`, plus `with`                         | Reads, writes, removes, renames                                                        |
| `pre_publish` | Last, before validate                | A read-write `tree`, plus `with`                         | Same as `post_place`. `error(msg)` stops the build with the hook's location and `msg`. |

Hooks of one point run in the order the recipe lists them. A `transform` is
cached by the identity of its hook and its input. The same input and the same
hook always give the same output, so the result can be reused.

### 10.2 What a script can use

Nothing else exists in a script's environment:

- `tree:read(p)`, `tree:write(p, s)`, `tree:remove(p)`, `tree:rename(a, b)`,
  `tree:exists(p)`, `tree:glob(pattern)`, `tree:size(p)`. Every `p` is parsed
  as a `TreePath`, so `..` and absolute host paths are refused. `glob` returns
  sorted paths. In `generate`, `write`, `remove` and `rename` raise an error.
  `tree:write` stores the bytes in the cache as a blob. Files never pass
  through the host filesystem by path.
- `with`, the hook's parameters, converted through serde.
- `log.info(msg)` and `log.warn(msg)`. They go to the `Observer`, labelled
  with the hook. `print` is `log.info`.
- `json.encode`, `json.decode`, `yaml.encode`, `yaml.decode`, `ini.encode`,
  `ini.decode`. Encoders sort keys. The INI codec is about a hundred lines in
  kitbash, not a dependency. It handles sections, `key=value`, `;` and `#`
  comments, and keeps the order of decoded keys within a section.
- `sha256(bytes)`, returning 64 lower-case hex digits.
- `require(name)`, for names under the recipe's `modules` only. A module is
  loaded once per hook run, in the same sandbox.
- The Luau standard libraries `string`, `table`, `math`, `utf8`, `buffer` and
  `bit32`. Everything else is removed: `os`, `io`, `debug`, `coroutine`
  (Q11), `loadstring`, `load`, `getfenv`, `setfenv`, `collectgarbage`,
  `newproxy`.

### 10.3 Sandbox settings

For every hook run:

1. A new `Lua` is made with only the libraries above.
2. `math.randomseed` is called with the first 8 bytes of
   `SHA-256(build identity ∥ hook identity)`. Then `math.randomseed` is removed.
3. The API above is installed.
4. `Lua::sandbox(true)` is enabled. Globals become read-only and each script
   gets its own environment.
5. `set_memory_limit` is set. The default is 256 MiB (Q7). Going over stops the
   hook with "hook <where> used more than 256 MiB".
6. An interrupt callback counts ticks. Luau calls it at function calls and loop
   back-edges, not at every instruction. Past the budget, the hook stops with
   "hook <where> ran too long: it may loop forever". The default is set in M2,
   after measuring (Q7).

A hook's identity is the hash of its script, its `with` values in canonical
JSON, and the hashes of the declared modules. It is part of the build
identity.

## 11. The Generator trait

wiiform's `Kind` trait lets a device add one settings key, with the files,
named folders and made folders that key implies. kitbash generalizes it. A host
crate registers Generators, and each adds one key to targets:

```rust
pub trait Generator: Send + Sync + 'static {
    /// The target key, such as `apps`.
    const KEY: &'static str;
    /// The key's value, as the recipe gives it.
    type Settings: DeserializeOwned + JsonSchema;

    /// Turns the settings into entries. Pure: no I/O.
    fn plan(&self, settings: Self::Settings, cx: &mut PlanCx<'_>) -> Result<Vec<PlannedEntry>, GeneratorError>;
}

pub struct PlannedEntry {
    pub label: String,                 // used in errors and notices
    pub source: FileSource,            // the same sources and sha256 rules as the recipe
    pub member: Option<RepoPath>,
    pub op: Op,                        // the built-in ops, or Op::Custom
}

/// A placement only a Generator knows.
pub trait Place: Send + Sync {
    /// Where the archive's files go. The archive is listed, not read.
    fn place(&self, listing: &Listing) -> Result<Vec<(TreePath, MemberRef)>, PlaceError>;
    /// Checks the final tree, such as "apps/<key>/ holds boot.dol". Runs after hooks.
    fn check(&self, tree: &TreeView<'_>) -> Result<(), PlaceError> { Ok(()) }
    /// Folders to create even when empty.
    fn folders(&self) -> Vec<DirPath> { Vec::new() }
}
```

`Registry::register(G)` stores an object-safe wrapper around each Generator.
Parsing reads a target through a `DeserializeSeed` that holds the registry.
When it meets a registered key, it hands that key's value to the Generator's
`Settings`, through `erased-serde`. Line numbers inside the value survive (to
be confirmed in an M1 spike). This is still pure.

`PlanCx` gives the Generator the target's name and profile and the recipe's
folder, but no I/O. Generated entries go after the target's own entries, in
key order, then in the order the Generator returns them.

**The proof**: `examples/apps-generator` registers `apps`:

```yaml
targets:
  sd:
    profile: fat32
    apps:
      wiixplorer:
        github: { repo: dimok789/wiixplorer, tag: …, asset: "*.zip" }
```

Its `Place` finds the archive's one folder holding `boot.dol` or `boot.elf`.
That folder becomes `apps/<key>/`. Its `check` makes sure that
`apps/<key>/boot.dol` or `boot.elf` exists after hooks. This is wiiform's
`app_folder` and `with_boot_file`. A test builds a recipe with `apps` through
the full pipeline, and a second test checks the schema includes the `apps`
fragment.

## 12. Errors

The library uses `thiserror`. The CLI wraps errors with `anyhow` to add
context. Every error the user sees says where in the recipe it comes from:

```rust
pub struct Error { pub at: Option<Location>, pub kind: ErrorKind }
pub struct Location { pub target: Option<TargetName>, pub entry: Option<EntryRef>, pub hook: Option<HookRef>, pub line: u32, pub column: u32 }
pub enum EntryRef { Index(usize), Named(String), Generated { key: &'static str, label: String } }
```

Shown as:

```
error: targets.sd.entries[2] (hekate), line 21: the release CTCaer/hekate v6.5.6 has no asset matching hekate_ctcaer_*_Nyx_1.9.6.zip
error: targets.sd.entries[4] (emummc.txt), line 31: file does not match its SHA-256
       expected 51c031bbde08df34bd8ebc859b9bb8b635cd406d9fb57f83f17b25b88fdc04b1
       got      9e2c…
```

No `unwrap` or `expect` outside tests. Clippy enforces it (`unwrap_used` and
`expect_used`, with `allow-unwrap-in-tests` and `allow-expect-in-tests`).

## 13. Command line

```
kitbash build RECIPE -o OUT [--target NAME] [--offline]
kitbash check RECIPE
kitbash schema
kitbash cache path
kitbash cache gc
```

- `build` runs every phase. Notices go to stderr. Exit code 0 on success, 1 on
  any build error, 2 on a usage error.
- `check` runs parse and plan. It prints the plan's summary, one line per op.
- `schema` prints the JSON Schema of the core, without Generators.
- `cache` needs `KITBASH_CACHE`. Without it, `cache path` says no cache is set
  and exits 1.

`RECIPE` may be `-` for stdin. Relative paths then start at the current folder.

## 14. Security summary

- Downloads use HTTPS only, follow at most five redirects (each HTTPS, with no
  user, password or fragment), and give up connecting after 30 seconds. This is
  wiiform's client.
- A `url` cannot be fetched without its `sha256`. This is checked when the
  recipe is read, not after downloading.
- Zip-slip, RAR path traversal and archive links are refused before anything is
  written.
- Archive members and totals have size limits, counted while copying.
- `inline_xz` uses a 128 MiB dictionary limit, as wiiform does.
- Hooks run sandboxed, with memory and time limits. They see no host path and
  no network.
- The output folder must not exist. Publishing never replaces anything.
- The YAML parser has wiiform's budget (depth, nodes, aliases).

## 15. Dependencies

The brief's set, as wiiform uses them: `reqwest` (blocking, rustls), `zip`,
`rars`, `globset`, `schemars`, `serde`, `serde-saphyr`, `serde_json`, `sha2`,
`sha1`, `lzma-rust2`, `base64`, `hex`. Also `mlua` (`luau`, `serde`),
`thiserror` in the core, and `clap` and `anyhow` in the CLI.

Added, and why:

| Crate          | Why                                                                                                                         |
| -------------- | --------------------------------------------------------------------------------------------------------------------------- |
| `rustix`       | The `NOREPLACE` rename and the non-blocking open, without `unsafe` and without libc calls by hand. wiiform-cli uses it too. |
| `tempfile`     | The staging folder and the cache used for a single build, removed even on error.                                            |
| `erased-serde` | Lets a Generator's settings be read in the middle of the recipe, with their line numbers.                                   |
| `semver`       | M3 only: tag ranges in the lockfile. wiiform uses it.                                                                       |

For tests only: `jsonschema` (the agreement test), `rcgen` and `rustls` (the
local HTTPS server and its certificate), `zip` with writing and `rars` with
`write` (fixture archives built in code), `tempfile`.

wiiform also uses `libc` for `O_NONBLOCK`. rustix replaces it. `derive_more` is
left out: the newtypes are few enough to write by hand.

## 16. Tests

- No test uses the real network. The HTTP client cannot reach a host the test
  did not set up. Tests use a local HTTPS server with a certificate made by
  `rcgen`. `Transport` is a core setting, not an environment variable. Through
  it, tests add that certificate as a root and point the GitHub API, raw and
  download URLs at the local server.
- The mock GitHub API serves release metadata, with and without digests,
  commit trees, and branch comparisons. Tests check the request count: one per
  release, one per commit tree.
- Fixture archives are built in the test code when possible. Binary fixtures
  are committed only when they cannot be built, such as an old RAR format.
- Parse tests follow wiiform's style: a YAML snippet and the expected value or
  error message.
- The schema staleness and agreement tests.
- The determinism test (see [9.2](#92-determinism)).
- The `switch-basic` test seeds a cache and builds offline.
- Archive tests cover zip-slip, absolute paths, drive letters, links,
  encrypted and multi-volume RARs, oversized members, and lying size headers.
- M2 adds hook escape tests: calling `io`, `os`, `debug`, `loadstring`,
  `getfenv` and `require` of an undeclared module; `tree:read("../x")` and
  `tree:read("/etc/passwd")`; an infinite loop; a memory blow-up; changing
  globals of another script; `string.rep` with a huge count.

`cargo test`, `cargo clippy --all-targets` and the determinism test must pass
at the end of M1 and M2.

## 17. M3 design notes

No code yet. These notes shape M1 so M3 needs no rework.

### 17.1 Lockfile

`kitbash lock RECIPE` writes `kitbash.lock` beside the recipe.
`kitbash update RECIPE [ENTRY…]` refreshes it, all of it or the named entries.
A lock lists, per job: the resolved tag (from `latest` or a semver range such
as `^1.12`), the resolved asset name (from a glob), the download URL, and the
`sha256`. It also lists the commit for a `github_file` that names a branch
instead of a commit, if that is allowed. It records the hash of the recipe it
was made from.

When a lock exists, `build` uses it and only it. A recipe that changed since
the lock stops the build with "run kitbash lock". `--offline` then works for
every source, since every hash is known. The lock's hash replaces the build
identity as the seed of `math.random`.

### 17.2 `sync`

`kitbash sync RECIPE --to CARD` updates an existing card in place. The card
holds an ownership manifest, `.kitbash/manifest.json`. It lists each file the
last build placed, with its hash, plus the recipe's identity.

1. Build the new tree, as far as validate.
2. Compare it with the manifest and the card:
   - A file in the new tree and not on the card is added.
   - A file the manifest owns and the new tree changes is replaced. If the user
     changed it since (its hash differs from the manifest's), it is a
     conflict. It is kept unless `--force` is given.
   - A file the manifest owns and the new tree drops is removed.
   - A file on the card that the manifest does not own is never touched. If the
     new tree wants its path, that is a conflict, unless `--adopt` is given.
3. Write new files under temporary names in their folder, then rename them.
   Remove dropped files last. Write the manifest last, by rename.

A card cannot be updated atomically. A sync that stops halfway leaves the old
manifest. The next sync sees the half-written files as user changes and
reports them, so nothing is lost silently.

### 17.3 Output formats

`build --format dir|zip|fat32-image`. `dir` is the default.

- **zip**: members in sorted order, every time set to 1980-01-01 00:00, no
  extra fields, a fixed deflate level, and fixed modes.
- **fat32 image**: an image file of a given `--size`, or the smallest size that
  fits. It needs a FAT writer, such as the `fatfs` crate (MIT), to be justified
  then. The volume ID comes from the build identity. Every time is fixed, and
  files are added in sorted order, so the image is reproducible.

Both formats are written to a temporary file and renamed, like `dir`.

## 18. Open questions

Each needs an answer before M1. My suggestion comes first.

1. **Collisions inside one entry.** Two `extract` globs mapping two archive
   files onto one path: an error always, or the target's policy? Suggestion:
   always an error. One entry contradicting itself is a recipe mistake.
2. **Empty folders.** Kept from archives, as described in
   [Archives](#6-archives). Should a recipe also be able to make an empty
   folder (a `mkdir` op), or only Generators and hooks? Suggestion: Generators
   and hooks only for now.
3. **Modes on `posix`.** Keep the exec bit from a zip's or RAR's Unix mode, or
   write everything `0644`? Suggestion: keep the exec bit on `posix` only.
4. **Modification times.** A fixed time (1980-01-01, which FAT can store), the
   time in `SOURCE_DATE_EPOCH`, or left as written? Suggestion: fixed
   1980-01-01, overridden by `SOURCE_DATE_EPOCH` when set.
5. **Cache trust.** Trust a blob's name, as wiiform does and as the offline
   example test needs, or hash it again on each use? Suggestion: trust it, and
   add `kitbash cache verify` to check every blob.
6. **`cache gc`.** Before the lockfile, remove partial files and blobs unused
   for 30 days? Suggestion: yes, with `--older-than DAYS`.
7. **Limits.** Defaults of 8 GiB per archive member, 32 GiB per archive,
   256 MiB of hook memory, and a hook tick budget set in M2. May a recipe raise
   them? Suggestion: a top-level `limits:` key, included in the build
   identity.
8. **FAT names.** Should `fat32` and `exfat` refuse the DOS reserved names
   (`CON`, `NUL`, `COM1`…) and names ending in a dot or a space? Should paths
   be NFC-normalized before comparing? Suggestion: refuse both, and compare in
   NFC without rewriting names.
9. **Floating refs.** M1 refuses `tag: latest` and semver ranges until the
   lockfile exists. Is that acceptable? Suggestion: yes.
10. **Crate name.** Is `kitbash` free on crates.io? It must be checked before
    publishing. Should both crates be published (`kitbash` and
    `kitbash-core`)?
11. **`coroutine`.** Luau's coroutines are harmless in a sandbox, and some
    libraries use them. Allow them? Suggestion: allow.
12. **The switch example.** Which file does sys-patch's README ask to add, and
    where does the hbmenu backup go? The example uses
    `/switch/hbmenu_backup.nro` until told otherwise.
13. **Asset globs.** Allowing a glob in `github.asset`, with "exactly one
    match", is new compared with the brief. Is that acceptable? It is what
    makes Renovate bumps work, since asset names hold commit hashes.
14. **Several targets in one build.** The output holds one folder per target.
    Should targets instead share nothing but the cache, each built with its own
    `-o`? Suggestion: keep one output with one folder per target. A single
    `--target` gives the plain tree.
