# parmentier design

parmentier is the project and its crates: `parmentier-core`, the library, and
`parmentier`, which installs the `parm` command. Only the command is `parm`.
Everything written in a file or the environment says `parmentier`, so it is
never read as "param": `parmentier: 1` at the top of a recipe,
`parmentier.lock`, `PARMENTIER_CACHE`, and the `.parmentier/` folder on a card.

parmentier builds a directory tree from a recipe. The tree can be an SD card, a
USB drive, a release bundle, or anything else. A recipe names **packages**.
Each package says where its files come from, where they go, and which Luau
hooks adjust them. parmentier fetches every file, checks it against its SHA-256,
places it, runs the hooks, and publishes the tree in one atomic rename. Two
builds from the same recipe and the same lock give identical trees: the same
paths, bytes and modes.

The core holds no console-specific code. Console rules, such as wiiform's
`apps`, plug in through the `Generator` trait.

This document is milestone M0. It has no code. [Decisions](#19-decision-log)
records the answers given so far. [New open questions](#20-new-open-questions)
come from this revision.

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
11. [Generators](#11-generators)
12. [Errors](#12-errors)
13. [Command line](#13-command-line)
14. [Security summary](#14-security-summary)
15. [Dependencies](#15-dependencies)
16. [Licenses of dependencies](#16-licenses-of-dependencies)
17. [Tests](#17-tests)
18. [M3 design notes](#18-m3-design-notes)
19. [Decision log](#19-decision-log)
20. [New open questions](#20-new-open-questions)

## 1. Decisions already made

| Topic        | Decision                                                                                                                                                                                                                                                                    |
| ------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| License      | 0BSD. Every source file starts with `// SPDX-License-Identifier: 0BSD`. Code ported from wiiform is relicensed by its author. Dependencies must have permissive licenses, checked by a tool (see [16](#16-licenses-of-dependencies)).                                       |
| Platforms    | Linux, macOS and Windows. Everything that differs by OS sits in `sys/`: `sys/unix.rs` and `sys/windows.rs` offer the same functions.                                                                                                             |
| Workspace    | `parmentier-core` is the library: no clap, no process exit, no printing. `parmentier` is the CLI crate: a library generic over Generators, and the binary `parm`. wiiform will depend on both.                                                                                                                     |
| Phases       | Parse, plan, fetch, place, hooks, validate, publish. Each phase is a function from one data type to the next. Nothing fetches while deserializing: no thread-local `Scope`, unlike wiiform.                                                                                 |
| Recipe shape | A target holds a **map of packages**, keyed by name, like wiiform's `apps`. There is no list of entries and no target-level hooks: every hook belongs to a package.                                                                                                         |
| Example test | `examples/switch-basic.yaml` pins real releases with real hashes. Its test seeds a temporary cache with small synthetic archives stored under those real hashes, then builds with `--offline`. The cache trusts a blob's name (see [The cache](#7-the-cache)). |
| Edition      | Rust 2024, as wiiform. The minimum Rust version is whatever mlua 0.12 needs.                                                                                                                                                                                                |

## 2. The recipe

A recipe is one YAML document. YAML anchors are allowed, and are the way to
share a source between targets. Merge keys (`<<`), custom tags and multiple
documents are not, as in wiiform's `yaml.rs`.

The recipe's top level, its targets and its packages also take keys of your
own, which start with `x-`. parmentier ignores them. They hold notes, such as
the firmware a card is made for, anchors to share, and the version of a
package whose source does not say it, beside a comment Renovate reads. The
other keys stay strict, and `files` entries take no `x-` keys:

```yaml
x-firmware: { version: 19.0.1 }
x-sources:
  hekate: &hekate { repo: CTCaer/hekate, tag: v6.5.6, asset: "hekate_ctcaer_*.zip" }
targets:
  sd:
    profile: fat32
    packages:
      ctgp-dx:
        # renovate: datasource=custom.ctgpdx depName=ctgp-deluxe
        x-version: 1.1.1
        google_drive: 1ZI7vtjWWDpxB83WZhK5gbdr1kciom_ZS
        sha256: …
        unpack: /
```

### 2.1 Top level

```yaml
parmentier: 1         # format version, required; only 1 exists
limits: { … }         # optional; see 2.8
targets:              # required; at least one
  <name>: <target>
```

A target or package name is lower-case ASCII letters, digits, `-`,
`_` and `+`. A target's name names its output folder when a build has several
targets.

### 2.2 Targets

```yaml
targets:
  sd:
    profile: fat32         # fat32 | exfat | posix; required
    collisions: error      # error | overwrite | keep_first; default overwrite
    packages:
      <name>: <package>
    # A key registered by a Generator also goes here, such as `apps:`.
```

`profile` has no default. A card that will be read as FAT32 must say so, or
the 4 GiB check would be silently skipped.

Packages are applied in the order the recipe lists them. When a target also
holds Generator keys, the target's keys are taken in the order the recipe
lists them, then each key's packages in order. YAML says a mapping has no
order. parmentier, like wiiform, reads it in the order written, and says so in its
documentation. The order only matters when two packages write the same path
(see [Collisions](#81-collisions)).

### 2.3 Packages

A package is a name and up to four parts:

| Part           | Keys                                                           | Meaning                                                                                                                                                 |
| -------------- | -------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Main source    | One source key, and the keys that source takes (see 2.4)       | The package's main file, usually an archive.                                                                                                           |
| Placement      | One of `to`, `unpack`, `extract`, `folder`                      | Where the main source goes. Required with a main source: there is no default.                                                                           |
| Extra files    | `files: { <path>: <file> }`                                    | More files the package owns, each at its own path. A file is a source with `sha256`, `member`, `newline` and `transform`, placed with `to` at its key. |
| Hooks          | `post`, `check`                                                | Luau scripts that run once all packages are placed (see [Hooks](#10-hooks)).                                                                           |

Plus `collisions`, which overrides the target's policy for this package's
files (see [8.1](#81-collisions)).

A package needs a main source, `files`, or a hook. All three are optional, so
a package can be:

- one archive: `atmosphere: { github: …, unpack: / }`;
- an archive and extra files: Atmosphère with `fusee.bin`, sys-patch with its
  `config.ini`;
- loose files only: `emummc: { files: { /atmosphere/hosts/emummc.txt: { url: … } } }`,
  or wiiform's Nintendont, pinned file by file to a commit;
- a hook only, for a change that belongs to no package.

The package's name labels everything it does, in errors, notices, and (in M3)
the ownership manifest that `sync` uses.

A main source always names its placement, even `unpack: /`. Nothing is
implied. A placement that needs an archive, used on a file that is not one,
stops the build: "package fusee: fusee.bin is not a zip, RAR or 7z archive:
use `to`".

### 2.4 Sources

| Key           | Value                                         | `sha256`                                                  | `member` allowed |
| ------------- | --------------------------------------------- | --------------------------------------------------------- | ---------------- |
| `path`        | Local path, relative to the recipe's folder   | Optional; checked when given                              | Yes              |
| `url`         | HTTPS or HTTP URL                             | **Required**                                              | Yes              |
| `inline`      | UTF-8 text, with `newline`                    | None: the recipe holds the bytes                          | No               |
| `inline_b64`  | The file, base64                              | None                                                      | Yes              |
| `inline_xz`   | The file xz-compressed, then base64           | None                                                      | Yes              |
| `github`      | `{repo, tag, asset}`, a release asset         | Required only when the release publishes no digest        | Yes              |
| `github_file` | `{repo, commit, path, branch?}`, a repo file  | Optional; the commit's git blob hash is always checked    | Yes              |
| `google_drive`| A shared file's id, the part after `/file/d/` | **Required**                                              | Yes              |
| `github_tree` | `{repo, commit, path}`, `path` a glob         | None: each file's git blob hash is checked                | Yes; main source only |

A key a source does not take is refused: `sha256` beside `inline`, `newline`
beside `path`, `member` beside `unpack`. Text is never an archive, so an
`inline` main source only goes `to` a file.

When `sha256` is given, it must match. When GitHub publishes a digest and the
recipe gives a `sha256` too, the two must agree. With `member`, `sha256` is the
archive's hash, not the member's.

When a hash does not match, the error shows both hashes. A URL without a
version, such as a guide's `hekate_ipl.ini`, changes upstream without notice.
The user then needs the new hash to update the recipe.

**path**

```yaml
brawl-settings:
  files:
    /Project+/launcher/loader.cfg: { path: ./brawl-settings/project+-loader.cfg }
```

A `path` must lead to a regular file, opened without blocking (FIFOs and
devices are refused, as wiiform's `open_regular_file` does). It may leave the
recipe's folder: the recipe's author runs the build.

**url**

```yaml
bootmii-sd-files:
  url: https://wii.hacks.guide/assets/files/bootmii_sd_files.zip
  sha256: 02973f1403f4de00c5f615eaa99ccc9e032476b378f1a18f62d64a056628e9e0
  unpack: /
```

**inline_b64** and **inline_xz**

```yaml
hello:
  files:
    /hello.txt: { inline_b64: SGVsbG8K }
payload:
  inline_xz: /Td6WFoAAATm1rRGAgAhARYAAAB0L+Wj…   # xz -c FILE | base64
  member: payload.bin                            # the decompressed file is an archive
  to: /bootloader/payloads/payload.bin
```

Whitespace inside the base64 is ignored, as in wiiform.

**inline**

```yaml
sys-patch:
  github: { repo: impeeza/sys-patch, tag: v1.6.3.0, asset: "sys-patch-*.zip" }
  unpack: /
  files:
    /config/sys-patch/config.ini:
      inline: |
        [options]
        patch_sysmmc=1   ; 1=(default) patch sysmmc, 0=don't patch sysmmc
        patch_emummc=1   ; 1=(default) patch emummc, 0=don't patch emummc
        enable_logging=1 ; 1=(default) output /config/sys-patch/log.ini 0=no log
        version_skip=1   ; 1=(default) skips out of date patterns, 0=search all patterns
      newline: lf        # lf (default) | crlf
```

YAML's block chomping indicator controls the trailing newlines. parmentier adds
no option for them:

| Indicator | Trailing newlines                    |
| --------- | ------------------------------------ |
| `\|`      | Exactly one                          |
| `\|-`     | None                                 |
| `\|+`     | All the blank lines at the end, kept |

`newline: crlf` turns every LF into CRLF after YAML is read. There is no
templating. A file whose content depends on other files comes from a `post`
hook.

A static file belongs in `files` as `inline`, not in a hook. It is shorter,
needs no sandbox, and the schema checks it.

**github**

```yaml
atmosphere:
  github:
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
checks. M1 refuses floating tags such as `latest`. They arrive with the
lockfile in M3.

**github_file**

```yaml
nintendont:
  files:
    /apps/nintendont/boot.dol:
      github_file:
        repo: FIX94/Nintendont
        commit: &nintendont 7a183459939653cb7bcf59ab137c2758a9f9fae0
        path: loader/loader.dol
        branch: master   # optional; checked with one more request
    /apps/nintendont/meta.xml:
      github_file: { repo: FIX94/Nintendont, commit: *nintendont, path: nintendont/meta.xml }
```

`commit` is the full 40-digit hash, since a branch, tag or short hash could
move. parmentier lists the commit's tree through the GitHub API (one request per
commit) and checks the download against the git blob hash and size that the
commit records. This is ported from wiiform's `github.rs` (`RepoFile::find`,
`BlobCheck`). The file comes from the commit even when `branch` is given.

**github_tree**

```yaml
fpslocker-configs:
  # renovate: datasource=git-refs depName=masagrator/FPSLocker-Warehouse ref=v4
  github_tree:
    repo: masagrator/FPSLocker-Warehouse
    commit: b035d96e26a3572f9c34c229c6e10baa64ab28f5
    path: "SaltySD/plugins/FPSLocker/patches/{01007EF00011E000,0100F2C0115B6000}/*.yaml"
  unpack: /
```

The files of a commit that the `path` glob matches, placed as an archive's
members: their paths are the repository's, and `unpack`, `extract`, `folder`
and `to` with `member` place them. `to` alone is refused, since a tree is
never one file; a `files` entry, which is one file, takes `github_file`
instead. `*` stays within a folder and `**` crosses folders. Folders are left
out; a link or a submodule the glob matches is refused, as is a glob that
matches nothing. The paths and sizes are checked as an archive's are, against
the same limits, before anything downloads.

The commit's tree is listed once, as for `github_file`. Each file then
downloads from `raw.githubusercontent.com` and is checked against its git blob
hash, so no `sha256` is given. A file git records as executable keeps 0755.
The files are stored in the cache, with a manifest of their paths, SHA-256s
and modes. The manifest is the job's blob: its hash enters the build identity,
and a record keyed by the repository, the commit and the glob lets an offline
build find it. A Renovate `git-refs` bump of the commit takes in the files the
glob matches then, with no other edit.

**google_drive**

```yaml
ctgp-dx:
  # https://drive.google.com/file/d/1ZI7vtjWWDpxB83WZhK5gbdr1kciom_ZS
  google_drive: 1ZI7vtjWWDpxB83WZhK5gbdr1kciom_ZS
  sha256: …
  unpack: /
```

The id is the part after `/file/d/` in the file's link; the link itself is
refused. Drive publishes no digest, so `sha256` is required, as with `url`.
parmentier asks `drive.usercontent.google.com/download?id=…&export=download&confirm=t`:
`confirm=t` skips the virus-scan page Drive shows for large files. Drive
answers with the file as an attachment, or with a page. A page is never taken
for the file: its title names the failure. "Quota exceeded" means the file was
downloaded too often lately, and says to try again in a day or to download it
by hand and use `path`. A 404 means no file has the id, or it is not shared
with anyone who has the link.

### 2.5 Placement

A main source has exactly one placement. There is no default.

**to**: copy the file (or the chosen `member`) to a file path. The root is not
a file path, so `to: /` is refused when the recipe is read. `files` entries are
always placed this way, at their key.

```yaml
90dns-tester:
  github: { repo: meganukebmp/Switch_90DNS_tester, tag: v1.1.0, asset: Switch_90DNS_tester.nro }
  to: /switch/Switch_90DNS_tester.nro
```

**unpack**: unpack the whole archive into a folder, `/` for the root.

```yaml
bootlogos:
  url: https://switch.hacks.guide/files/bootlogos.zip
  sha256: f012711e9c027d5aef4110eeab44d073b57817841c9b0331d720e14fd554b423
  unpack: /bootloader/
```

**extract**: a map from globs over the archive's paths to folders. This is
ported from wiiform's `device/extract.rs`. A matching file loses the folders the
glob names before its `**`, or every folder when there is no `**`, and keeps
the rest. A file no glob matches is left out. A glob matching nothing, or a
file matching two globs, is an error.

```yaml
sphaira:
  github: { repo: NaGaa95/sphaira, tag: 1.1.4, asset: sphaira.zip }
  extract:
    "switch/**": /switch/          # switch/sphaira/sphaira.nro → /switch/sphaira/sphaira.nro
    "config/**": /config/          # nx2/… matches nothing and is left out
```

**folder**: a glob over the archive's folders. It must match exactly one
folder, and that folder's contents land in `to`. This is ported from wiiform's
`device/app/folder.rs`.

```yaml
pplus-app:
  github: *pplus      # the Project+ release, anchored where it is first written
  folder: { from: "*/apps/project+", to: /apps/project+/ }
```

`unpack`, `extract` and `folder` need an archive: a zip, a RAR or a 7z. An `inline`
main source, or one with `member`, only takes `to`, and needs it.

### 2.6 Hooks in the recipe

Hooks belong to what they change:

| Key         | Where                               | Runs                                                       |
| ----------- | ----------------------------------- | ---------------------------------------------------------- |
| `transform` | On a main source or a `files` entry | After the source is fetched and checked, before placement  |
| `post`      | On a package                        | Once every package is placed, in package order             |
| `check`     | On a package                        | After every `post`, read-only; may stop the build          |

A hook is Luau, written in the recipe or kept in a local file beside it:

```yaml
post: |
  tree:rename("hbmenu.nro", "switch/hbmenu.nro")

transform: { path: hooks/patch.luau }
```

A `transform` gets its input as the script's arguments, `...`, and returns
its result (see [10.1](#101-hook-points)).

Hooks are a last resort, kept small on purpose (N4, N11). There are no shared
modules, no `require`, no parameters, and no remote scripts. A hook is one
script, read whole, and what it does is visible from the recipe. A package
has at most one hook of each kind.

### 2.7 A worked example: `examples/switch-basic.yaml`

This example is shaped after a real Switch card. Every hash is real. A
`github` source may leave out `sha256` when GitHub publishes a digest, but
the example pins each one, so the card builds offline from the cache
(`examples/switch-basic.yaml` is the M1 version, without the sphaira hook).
The Renovate comments are optional.

```yaml
parmentier: 1
targets:
  sd:
    profile: fat32
    collisions: error
    packages:
      atmosphere:
        # renovate: datasource=github-releases depName=Atmosphere-NX/Atmosphere
        github: { repo: Atmosphere-NX/Atmosphere, tag: 1.12.3, asset: "atmosphere-*+hbl-2.4.5+hbmenu-3.6.1.zip" }
        unpack: /
        files:
          /bootloader/payloads/fusee.bin:
            github: { repo: Atmosphere-NX/Atmosphere, tag: 1.12.3, asset: fusee.bin }
      hekate:
        # renovate: datasource=github-releases depName=CTCaer/hekate
        github: { repo: CTCaer/hekate, tag: v6.5.6, asset: "hekate_ctcaer_*_Nyx_1.9.5.zip" }
        unpack: /
        files:
          /bootloader/hekate_ipl.ini:
            url: https://switch.hacks.guide/files/emu/hekate_ipl.ini
            sha256: 08f1a17a588caabd06cddb7d6342284589ddba253e23745ab03a27c3e2ec4685
      bootlogos:
        url: https://switch.hacks.guide/files/bootlogos.zip
        sha256: f012711e9c027d5aef4110eeab44d073b57817841c9b0331d720e14fd554b423
        unpack: /
      emummc:
        files:
          /atmosphere/hosts/emummc.txt:
            url: https://nintendohomebrew.com/assets/emummc.txt
            sha256: 51c031bbde08df34bd8ebc859b9bb8b635cd406d9fb57f83f17b25b88fdc04b1
      sphaira:
        # renovate: datasource=github-releases depName=NaGaa95/sphaira
        github: { repo: NaGaa95/sphaira, tag: 1.1.4, asset: sphaira.zip }
        extract: { "switch/**": /switch/, "config/**": /config/ }
        post: |
          -- sphaira becomes the homebrew menu. Atmosphère's hbmenu goes where
          -- sphaira's own "make default" option would put it.
          tree:rename("hbmenu.nro", "switch/hbmenu.nro")
          tree:copy("switch/sphaira/sphaira.nro", "hbmenu.nro")
      sys-patch:
        # renovate: datasource=github-releases depName=impeeza/sys-patch
        github: { repo: impeeza/sys-patch, tag: v1.6.3.0, asset: "sys-patch-*.zip" }
        unpack: /
        files:
          /config/sys-patch/config.ini:
            inline: |
              [options]
              patch_sysmmc=1   ; 1=(default) patch sysmmc, 0=don't patch sysmmc
              patch_emummc=1   ; 1=(default) patch emummc, 0=don't patch emummc
              enable_logging=1 ; 1=(default) output /config/sys-patch/log.ini 0=no log
              version_skip=1   ; 1=(default) skips out of date patterns, 0=search all patterns
      lockpick-rcm:
        # renovate: datasource=github-releases depName=sthetix/Lockpick_RCM_Pro
        github: { repo: sthetix/Lockpick_RCM_Pro, tag: 2.2.0, asset: "Lockpick_RCM_Pro-*.zip" }
        unpack: /
```

The paths follow the guides the files come from. `emummc.txt` is a 90DNS
hosts file, so it goes to `/atmosphere/hosts/`. `bootlogos.zip` and the
Lockpick archive are laid out from the card's root, so both use `unpack: /`.

### 2.8 Limits

```yaml
limits:
  archive_member: 8 GiB      # largest file unpacked from an archive
  archive_total: 32 GiB      # largest archive, unpacked
  hook_memory: 256 MiB
  hook_ticks: …              # set in M2, after measuring
```

Each key is optional. The values given are part of the build identity.

### 2.9 Working with Renovate

Each version is one plain YAML value, so a Renovate regex manager can update it
from a comment, as wiiform recipes already do. A `github` source with no
`sha256` and an asset glob needs nothing else changed. A `url` source pinned by
`sha256` fails on purpose when upstream changes, and its error shows the new
hash. M3's lockfile adds `parm update`, which does the same job without
Renovate.

## 3. The typed model and the schema

### 3.1 Exact types

Every rule a type can carry lives in a type, so the rest of the code never
checks it again. Checked values keep their type all the way through: fetch
jobs are keyed by them, and the HTTP client takes an `HttpsUrl` or a
`DownloadUrl`, never a string.

Every checked value is an [nnn](https://crates.io/crates/nnn) newtype: its
rules are validators with their messages, and nnn writes the constructor,
`Deserialize`, the schema's type and the error type. A type that parses its
text into something else, such as a path into a `TreePath` or a commit into
bytes, names its parsing function: `TryFrom<String = TreePath::parse_file>`
with `Deserialize<String>`. The function reads the syntax, such as a trailing
`/`, and the validators check the value, such as "not the root".

`Sha256` is the one exception: it is also made by hashing, and nnn only makes
a value through a check that may fail, or through `unsafe`, which parmentier
forbids. It stays a plain type with `#[serde(try_from = "String")]`.

No type has a hand-written `Deserialize` or schema, except `Entries`, the
ordered map with key positions, and the three helpers of
[3.2](#32-from-yaml-to-types).

| Type           | Rule                                                                                              | Origin                        |
| -------------- | ------------------------------------------------------------------------------------------------- | ----------------------------- |
| `Sha256`       | 32 bytes, from 64 hex digits                                                                      | wiiform `wad/sha256.rs`       |
| `Commit`       | 20 bytes, from 40 hex digits; the error explains why branches and short hashes are refused        | wiiform `github.rs`           |
| `RepoName`     | `owner/name`, each part "plain", kept as two parts                                                | wiiform `github.rs` (`plain`) |
| `Tag`          | A plain name, so it goes into a URL as is                                                         | wiiform `github.rs`           |
| `AssetPattern` | A plain name or a glob of plain names, compiled when read                                         | New                           |
| `RepoPath`     | `/`-separated names, each non-empty, not `.` or `..`, with no control characters                   | wiiform `github.rs` (`name_part`) |
| `HttpsUrl`     | `https`, a host, no user, no password, no fragment. Downloads take only this type, and a redirect is followed only if its target becomes one | wiiform `wad/https.rs` (`allowed_url`) |
| `BaseUrl`      | An `HttpsUrl` ending with `/`; joining a path to it stays below it                                | New                           |
| `LocalPath`    | A non-empty local path, relative to the recipe's folder                                           | New                           |
| `ArchivePath`  | A file inside an archive (`member`): a `TreePath` that is not the root, with `/` only               | New                           |
| `TreePath`     | A relative path in the tree (see [8.2](#82-paths))                                                | wiiform `device/card_path.rs` |
| `FilePath`     | A `TreePath` that is not the root                                                                 | New                           |
| `DirPath`      | A `TreePath`, root allowed                                                                        | New                           |
| `FolderGlob`   | A `globset` glob with `literal_separator`, checked when read                                      | wiiform `device/extract.rs`   |
| `Name`         | A target or package name                                                                          | New                           |
| `Version`      | The format version: exactly 1                                                                     | New                           |
| `ByteSize`     | `8 GiB`, `256 MiB`, or a plain number of bytes; never 0                                           | New                           |

The types follow the recipe's shape. Each variant holds only the keys it
takes, so a few fields are written twice rather than checked at run time:

```rust
pub struct Package {
    _keys: KnownKeys<Main>,                        // refuses unknown keys first
    pub main: Implicit<Main>,                      // flattened: the source's keys sit in the package
    pub files: Option<Entries<FilePath, One<Source>>>,
    pub post: Option<Hook>,
    pub check: Option<Hook>,
    pub collisions: Option<Collisions>,
}
pub enum Main {
    Path { path: LocalPath, sha256: Option<Sha256>, transform: Option<Hook>, placement: One<Placement> },
    Url { url: HttpsUrl, sha256: Sha256, transform: Option<Hook>, placement: One<Placement> },
    Inline { inline: String, newline: Newline, transform: Option<Hook>, to: FilePath },
    InlineB64 { inline_b64: Base64, transform: Option<Hook>, placement: One<Placement> },
    InlineXz { inline_xz: Base64, transform: Option<Hook>, placement: One<Placement> },
    Github { github: GithubAsset, sha256: Option<Sha256>, transform: Option<Hook>, placement: One<Placement> },
    GithubFile { github_file: GithubFile, sha256: Option<Sha256>, transform: Option<Hook>, placement: One<Placement> },
}
pub enum Placement {
    To { to: FilePath, member: Option<ArchivePath> },
    Unpack { unpack: DirPath },
    Extract { extract: Extract },
    Folder { folder: Folder },
}
pub enum Source { /* Main's seven variants, with `member` instead of a placement; `Inline` has none */ }
```

The plan turns a source into a `JobKey`, which holds what fetching needs:
a resolved local path, the inline bytes, a URL, a GitHub asset or file, and
the recipe's `sha256`. Equal keys are fetched once.

A Generator's custom placement exists only in packages a Generator makes. A
recipe cannot spell it.

### 3.2 From YAML to types

serde-saphyr reads the recipe straight into the types above. There is no raw
step. Three small helpers in `recipe/keyed.rs` let an enum's keys sit beside
other keys, as a package's source, options and placement do:

- `Implicit<T>` reads the keys `T` takes, finds the one tag key present
  (`url`, `to`…), and reads that variant as a struct that refuses keys it does
  not take. No tag means none; two tags is an error: "give only one placement:
  `to` or `unpack`". Unlike an `Option`, an error inside is reported, never
  read as "none".
- `One<T>` is the same, required: "give a source: one of path, url, …".
- `KnownKeys<K>` comes first in a struct, and refuses any key not in `K`:
  "unknown key `unpakc`". Being first, a typo is named before the source or
  placement is read. At the recipe's top level and in packages, it also lets
  `x-` keys through, and its error says your own keys start with `x-`. A
  target's keys are checked one by one as they are read, with the same rule.

Other errors are serde's own: "missing field `sha256`", "unknown field
`member`, expected one of …".

Trade-off: serde reads flattened keys from a copy that keeps no position. An
error in a package's source, options or placement points at the package's
key, named as plan errors name it (`sd › mk8 › ctgp-dx`); the same goes for
a `files` entry's source. An error in a hook, a scalar, or any other key
names its exact line. A parse
error names the line, not the target and package; plan and build errors name
both.

One rule is not a type: a package must do something (a source, `files`, or a
hook). `Recipe::parse` checks it after reading.

This step is pure. It reads no file and opens no connection.

### 3.3 The schema

The JSON Schema (draft 2020-12) is derived from the same types by `schemars`.
A main source's variants become a `oneOf` with no `additionalProperties` of
their own; the package's `unevaluatedProperties: false` then refuses any key
no matched variant took. So a source with a stray key, two sources, or two
placements match nothing. The recipe's top level, targets and packages allow
`x-` keys through `patternProperties`.

Two rules stay outside the schema, because only the network knows them: a
`github` asset's need for `sha256`, and a glob matching exactly one asset.

`parm schema` prints the schema. `schema/parmentier.schema.json` is committed,
and published at a stable URL per tag, for the `yaml-language-server` comment
wiiform recipes already use. Two tests guard it:

- **Staleness**: the committed file equals the generated one, as in wiiform.
- **Agreement**: a corpus of accepted and refused recipes goes through both the
  parser and the `jsonschema` validator. Both must agree on every recipe. Each
  refused recipe says which rule it tests.

With Generators, the host prints `schema::json_schema_with::<G>()`. Each
Generator adds its key's fragment to the target, and the target then needs
`packages` or one of those keys.

## 4. The phase pipeline

```
YAML ──parse──▶ Recipe ──plan──▶ Plan ──fetch──▶ Fetched ──place──▶ Tree
                                                                     │
          OUT ◀──publish── Staged ◀──materialize── Tree ◀──validate── hooks
```

`parm check` runs parse and plan only. It opens no connection.

| Phase       | Input → output                         | I/O                          | What it does                                                                                                                                                                                                                                                                                  |
| ----------- | -------------------------------------- | ---------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| parse       | `&str`, Generators `G` → `Recipe<G>`   | None                         | YAML to types. Every error has a line.                                                                                                                                                                                                                                                        |
| plan        | `&Recipe<G>`, base folder → `Plan`     | Reads local metadata only    | Resolves relative paths. Checks that `path` sources exist and are regular files, or folders for a `path` ending in `/`. Checks that the output does not exist. Hands Generator keys to their `Generator::plan`. Turns sources into deduplicated fetch jobs. Checks recipe paths against the profile.                                  |
| fetch       | `&Plan` → `Fetched`                    | Network, cache               | Runs the jobs on a small pool of scoped threads. Streams every download into the cache, hashing as it copies. Checks every hash. Decompresses `inline_xz`. Computes the build identity.                                                                                                     |
| place       | `&Plan`, `&Fetched` → `Tree`           | Reads archives, cache        | Lists archives. Runs `transform` hooks. Places each package's main source, then its `files`, in package order, into a virtual tree. Applies the collision policy on every insert.                                                                                                              |
| hooks       | `Tree` → `Tree`                        | Cache, for new blobs         | Runs every package's `post`, in package order. Then every `check` and every Generator `Place::check`.                                                                                                                                                                                          |
| validate    | `&Tree`, profile → `()`                | None                         | Path rules, file versus folder conflicts, and size limits of the profile.                                                                                                                                                                                                                     |
| materialize | `&Tree` → `Staged`                     | Writes the staging folder    | Writes the tree, in sorted order, to a staging folder beside the output.                                                                                                                                                                                                                      |
| publish     | `Staged` → `()`                        | One rename                   | Renames the staging folder to the output, refusing to replace anything.                                                                                                                                                                                                                       |

The brief lists validate before publish. parmentier also writes the tree between
them, so nothing reaches disk until the tree is known to be valid.

### 4.1 Data types

```rust
pub struct Plan {
    pub jobs: BTreeMap<JobKey, FetchJob>,       // deduplicated sources
    pub limits: Limits,
    pub targets: Vec<TargetPlan>,               // recipe order
}
pub struct TargetPlan {
    pub name: Name,
    pub profile: Profile,
    pub packages: Vec<PackagePlan>,             // `packages`, then each Generator key's, in recipe order
}
pub struct PackagePlan {
    pub name: Name,
    pub at: Location,                           // the target, the Generator's key, the package, its line
    pub placements: Vec<Placement>,             // main source first, then `files` in order
    pub collisions: Collisions,                 // the package's, or the target's
    pub post: Option<HookPlan>,
    pub check: Option<HookPlan>,
    pub place: Option<Arc<dyn Place>>,          // a Generator's placement, whose check runs last
}
pub struct HookPlan { pub point: Point, pub name: String, pub script: Arc<str>, pub identity: Sha256 }
pub struct Placement { pub at: Location, pub job: JobKey, pub member: Option<ArchivePath>, pub op: Op, pub transform: Option<HookPlan> }
pub enum Op { To(FilePath), Unpack(DirPath), Extract(Extract), Folder(Folder), Place(Arc<dyn Place>) }
pub enum JobKey { Path(PathBuf), Url(HttpsUrl, Sha256), Inline(Sha256), Github(RepoName, Tag, AssetPattern), GithubFile(RepoName, Commit, RepoPath) }

pub struct Fetched { pub identity: Sha256, pub blobs: BTreeMap<JobKey, Verified> }   // Verified = Blob + its Sha256
pub struct Tree {
    files: BTreeMap<FoldedPath, Node>,          // the key folds case when the profile does
    folders: BTreeMap<FoldedPath, Node>,
    notices: Vec<Notice>,
}
pub struct Node { pub path: TreePath, pub blob: Option<Blob>, pub mode: Mode, pub owner: Name }
pub enum Blob { File { path: PathBuf, size: u64 }, ZipMember { archive: PathBuf, index: usize, size: u64 } }
```

`Blob` and `Hashed` are ported from wiiform's `blob.rs`. A blob never sits whole
in memory. A file can be larger than the building machine's memory.

Every node records the package that **owns** it: the package that placed it,
or whose hook wrote it. A rename keeps the owner. M3's `sync` relies on this.

Two packages with the same source, such as Project+ on the SD card and on the
USB drive, share one fetch job. A YAML anchor writes the source once.

The library never prints. It reports progress and notices through an
`Observer` trait, which the CLI implements.

### 4.2 Build identity

The identity is the SHA-256 of a canonical JSON form of the plan, after fetch
has resolved every hash. It covers each source's final hash and each
placement, each target's profile and collision policy, the limits, and each
hook's identity (its script's hash). The identity stands in for "the lock
hash" until M3 adds a lockfile. It seeds `math.random` in `post` and
`check` hooks (10.3).

### 4.3 Offline builds

With `--offline`, every job must already be in the cache:

- `path`, `inline`, `inline_b64` and `inline_xz` need nothing.
- `url` needs its blob, found by its `sha256`.
- `github` needs a `sha256` in the recipe (or, in M3, the lock) and its blob.
  An asset glob cannot be resolved offline without the lock.
- `github_file` needs its blob and a record in the cache saying the blob was
  checked against that commit (see [The cache](#7-the-cache)).

`parm check` never needs any of these. It never fetches.

## 5. Module map

`parmentier-core/src`:

| Module                 | Origin                                                                                                                                                                                                |
| ---------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `lib.rs`               | New. The public API: `build`, `check`, `Options`, `Observer`, and the modules below.                                                                                                                  |
| `error.rs`             | New. `thiserror` types and `Location`.                                                                                                                                                                |
| `yaml.rs`              | Ported from `yaml.rs`: the serde-saphyr options and budget.                                                                                                                                            |
| `recipe/mod.rs`        | New: `Recipe`, `Target`, `Limits`.                                                                                                                                                                     |
| `recipe/package.rs`    | New: `Package`, `Main`, `Placement`, `Source`. The loose `files` map is modelled on `device/app.rs` (`Content::Files`, `LooseFile`).                                                                   |
| `recipe/keyed.rs`      | New: `Implicit`, `One` and `KnownKeys`, for an enum's keys beside other keys, and `x-` keys (see [3.2](#32-from-yaml-to-types)).                                                                        |
| `recipe/source.rs`     | Ported from `source.rs` (the `Source` enum, its `Display`, `base64`) and `github.rs` (`Asset`, `RepoFile`, `Commit`, `plain`, `name_part`).                                                          |
| `recipe/path.rs`       | Ported from `device/card_path.rs` (`CardPath` becomes `TreePath`). The character rules move to `profile.rs`.                                                                                          |
| `recipe/op.rs`         | Ported from `device/bundle.rs` (`Placement`), `device/extract.rs` (`Extract`) and `device/app/folder.rs` (`Folder`).                                                                                  |
| `recipe/hook.rs`       | New: hooks, short and long forms.                                                                                                                                                                      |
| `schema.rs`            | Ported idea from `schema.rs` (`sha256_for_url`), generalized.                                                                                                                                          |
| `plan.rs`              | New.                                                                                                                                                                                                   |
| `fetch/mod.rs`         | Ported from `source.rs` (`stage`, `expected_sha256`), rewritten as jobs.                                                                                                                               |
| `fetch/http.rs`        | Ported from `wad/https.rs` (`CLIENT`, `allowed_url`, `fetch`, `download`). New: a `Transport` setting for extra root certificates and API base URLs, used by tests.                                   |
| `fetch/drive.rs`       | New: Google Drive downloads, which tell the file from Drive's pages.                                                                                                                                   |
| `fetch/github.rs`      | Ported from `github.rs` (`find`, `RepoFile::find`, `check_branch`, `tree`, `BlobCheck`). New: asset globs, one metadata request per release.                                                          |
| `fetch/inline.rs`      | Ported from `source.rs` (`unxz`).                                                                                                                                                                      |
| `fetch/text.rs`        | New.                                                                                                                                                                                                   |
| `cache.rs`             | Ported from `source.rs` (`store`, `stored`, `Pending`). New: layout, sidecars, `gc`, `verify`.                                                                                                        |
| `hash.rs`              | Ported from `blob.rs` (`Hashed`) and `wad/sha256.rs` (`Sha256`).                                                                                                                                       |
| `blob.rs`              | Ported from `blob.rs` (`Blob`).                                                                                                                                                                        |
| `files.rs`             | Ported from `files.rs` (`open_regular_file`, `read_bounded`).                                                                                                                                          |
| `archive.rs`           | Ported from `archive.rs` (`Format`, `members`, `Names`, `zip_list`, `rar_files`, `Shared`). New: path checks, link refusal, limits, modes, empty folders kept.                                         |
| `place/mod.rs`         | New: applies the placements.                                                                                                                                                                           |
| `place/tree.rs`        | New: the virtual `Tree` and its owners. The collision logic is ported from `device.rs` (`Collisions`, `resolve`).                                                                                      |
| `profile.rs`           | New. The size rule is ported from `device.rs` (`check_fat32`), the character rules from `device/card_path.rs` (`parse`).                                                                               |
| `generator.rs`         | New (M2), modelled on `device.rs` (`Kind`): `Generator`, `Generators` for tuples, `Place`.                                                                                                             |
| `hooks/mod.rs`         | New (M2): runs `transform`, `post` and `check`.                                                                                                                                                        |
| `hooks/sandbox.rs`     | New (M2): the Luau state, its limits and globals.                                                                                                                                                      |
| `hooks/api.rs`         | New (M2): `tree`, `log`, `print`, `sha256`.                                                                                                                                                                   |
| `hooks/codec.rs`       | New (M2): `json`, `yaml` and `ini`.                                                                                                                                                                    |
| `materialize.rs`       | Ported from wiiform-cli `workflow.rs` (`write_tree`, `write_blob`).                                                                                                                                    |
| `publish.rs`           | Ported from wiiform-cli `workflow.rs` (`publish`, `validate_output`).                                                                                                                                  |
| `sys/unix.rs`          | Ported from `files.rs` (the `O_NONBLOCK` open) and wiiform-cli `workflow.rs` (`renameat_with` and `NOREPLACE`). New: modes.                                                                  |

`parmentier/src` (the CLI): `lib.rs` and `main.rs`. Both are new: clap,
anyhow, printing, exit codes. `lib.rs` holds the command line, generic over
the Generators: `main::<G>(name, version)` runs it as a program of its own,
and `Cli` nests in another program's clap command, with `Cli::run::<G>()`
and `report`. `main.rs` is `parm`: `main::<()>("parm", …)`.

`examples/apps-generator`: a crate that ports wiiform's `device/app.rs`
(`App`, `app_folder`, `with_boot_file`) as a `Generator`. It is not part of the
core.

Left in wiiform: `device/app.rs`, `device/bootmii.rs`, `device/rvloader.rs`,
`nand/*`, `save/*`, `wad.rs`, and `defaults.rs`. Once wiiform depends on
parmentier-core, `apps`, `bootmii` and `rvloader` become wiiform's Generators.

## 6. Archives

parmentier reads zip, RAR (1.3 to 7) and 7z archives, told apart by their first
bytes, as wiiform's `archive.rs` does for zip and RAR. A zip may start with a
self-extracting stub.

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
  redirection, is refused. wiiform already refuses both. parmentier adds a test
  for each.
- **Limits**: each member, and the archive's total, are counted while they are
  copied. The size an archive claims is never trusted. The defaults are
  `limits.archive_member` (8 GiB) and `limits.archive_total` (32 GiB).
- **Empty files** are kept. Atmosphère's `boot2.flag` is one. wiiform refuses
  an empty `member`. parmentier does not.
- **Folders**: `unpack` keeps the archive's empty folders, such as
  `atmosphere/flags/`, so the tree matches the archive. `extract` and `folder`
  keep the empty folders under what they select. A recipe cannot make an empty
  folder by itself. Generators and hooks can.
- **Modes**: a member's permission bits are kept, from the zip's, RAR's or 7z's
  Unix mode (see [9.2](#92-determinism)).
- **7z** (new, not in wiiform): read with `sevenz-rust2`, and unpacked into the
  cache as a solid RAR is, since a 7z's files are usually compressed together.
  The same checks apply: names are `TreePath`s, a link (a Unix link mode, or
  Windows' reparse-point attribute) is refused, encrypted files or names are
  refused, and sizes are counted while copying. Anti-items, the marks of a
  deletion in an update archive, are refused. A decoder may take at most 2 GiB
  for its dictionary: 7-Zip's largest presets take 1.5 GiB. Supported methods:
  LZMA, LZMA2, PPMd, Deflate, and the BCJ and delta filters. BZip2 is
  left out: its crate is under the bzip2-1.0.6 license, which `deny.toml` does
  not allow, and 7-Zip rarely uses it.
- Two files of one archive placed at one path, such as two `extract` globs
  mapping onto the same file, are always an error, whatever the collision
  policy. One package contradicting itself is a recipe mistake.

A `transform` on an archive receives the listing and returns the names to
keep. It can only drop files. Renaming is done by the placement or a `post`
hook.

## 7. The cache

`PARMENTIER_CACHE` names the cache folder. Without it, a fresh folder is made for
the build and removed at the end. Both cases work the same way.

```
$PARMENTIER_CACHE/
  blobs/ab/abcdef…            files, by SHA-256, the first byte as a folder
  partial/                     files being written; same filesystem as blobs/
  rar/<archive sha256>.json    the members of an unpacked solid RAR → their blobs
  zip/<archive sha256>.json    a zip's members, by index → their SHA-256
  github/trees/<owner>/<name>/<commit>.json   a commit's file list; never changes
  github/checked/<owner>/<name>/<commit>/<sha256 of path>   the blob a github_file check approved
  used/<sha256>                an empty stamp, touched each time a build uses a blob
```

A blob is written to `partial/` first, hashed while it is written, checked,
synced and then renamed into `blobs/`. An interrupted download never leaves a
blob under a name a later build would trust. This is wiiform's `Pending`.

A blob is trusted by its name. It is not hashed again on each use. The cache is
treated as part of the building machine. `parm cache verify` hashes every
blob and removes those whose content does not match their name, and removes
the zip records.

Zip archives are not unpacked: their members are read in place. Each
member's SHA-256 is hashed once, when the archive is first listed, and
recorded in `zip/`, so that comparing a tree with a card reads no member.
Copying a member still checks it against the record.

Release metadata is not cached, since a release can change. Commit trees are
cached, since a commit cannot.

`parm cache path` prints the cache folder. `parm cache gc
[--older-than DAYS]` removes partial files, and blobs whose `used` stamp is
older than 30 days by default.

## 8. Collisions and filesystem profiles

### 8.1 Collisions

When two packages place the same path, a collision policy decides. Packages
are taken in recipe order. This is wiiform's `Collisions`:

| Policy       | Result                                                                    |
| ------------ | ------------------------------------------------------------------------- |
| `overwrite`  | The later file replaces the earlier one. A notice names both packages.   |
| `keep_first` | The earlier file stays. A notice names the ignored package.              |
| `error`      | Two different files at one path stop the build. Identical files are fine. |

The policy is the target's, unless the later package sets its own
`collisions`. This keeps a strict target strict while letting a few packages
layer over each other, such as cover packs taken in turn:

```yaml
packages:
  covers-ja: { url: …, sha256: …, extract: { "wii/cover/JA/**": /rvloader/covers/ } }
  covers-fr: { url: …, sha256: …, extract: { "wii/cover/FR/**": /rvloader/covers/ }, collisions: overwrite }
  covers-en: { url: …, sha256: …, extract: { "wii/cover/EN/**": /rvloader/covers/ }, collisions: overwrite }
```

Whether two paths are "the same" depends on the profile: `fat32` and `exfat`
ignore case, `posix` does not. A path that is both a file and a folder is
always an error.

Hooks follow the same rule. A `post` hook that writes, copies or renames onto
a path another package owns goes through its package's policy. Under `error`,
a hook must remove the file first, which states the intent in the script. The
sphaira example renames `hbmenu.nro` away before copying over it, so it works
under `error`.

### 8.2 Paths

A `TreePath` is a list of names. Every profile shares these rules:

- A leading `/` means the root. A trailing `/` is accepted on folders.
- No empty name, no `.`, no `..`, no NUL, no `\`.

Each profile then adds its own:

| Rule                  | `fat32`                                       | `exfat`                       | `posix`         |
| --------------------- | --------------------------------------------- | ----------------------------- | --------------- |
| Case                  | Ignored                                       | Ignored                       | Kept            |
| Comparison            | In NFC, names kept as written                 | In NFC, names kept as written | Byte for byte   |
| Forbidden characters  | Control characters and `"*:<>?\|`             | Same as fat32                 | None more       |
| Reserved names        | `CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`, with any extension | Same as fat32 | None |
| Name ending           | Not in a dot or a space                       | Same as fat32                 | Anything        |
| Name length           | 255 UTF-16 units                              | 255 UTF-16 units              | 255 bytes       |
| Largest file          | 4 GiB − 1                                     | No practical limit            | No limit        |

Paths a recipe names are checked against the profile when the plan is made.
Paths from archives and hooks are checked in validate.

## 9. Publishing and determinism

### 9.1 Publishing

- `parm build` without `--target` builds every target. The output then holds
  one folder per target, named after it. With `--target NAME`, it builds that
  target only, and the output is its tree.
- The output folder must not exist. The plan checks this early. The final
  rename checks it again, refusing to replace anything.
- The staging folder is made beside the output, as `.parmentier-<random>`, so the
  rename stays on one filesystem.
- Files are written in sorted order and synced. Then the staging folder is
  synced and renamed with `NOREPLACE` (`renameat2` on Linux, `renameatx_np`
  on macOS, both through rustix). This is wiiform-cli's `publish`.
- On any error, the staging folder is removed and the output does not exist.

### 9.2 Determinism

- Every map and set is a `BTreeMap` or `BTreeSet`, or keeps recipe order.
  Archives are listed in sorted order. Folders are written in sorted order.
- No user name, host name or absolute path reaches the output.
- **Modes**: an archive member keeps its permission bits (`rwx` for owner,
  group and others). The setuid, setgid and sticky bits are dropped (N6). A
  file from any other source is `0644`, and a folder is `0755`. A hook can set
  a mode with `tree:mode(p, m)`.
- **Times** are not set. Every file and folder has the time it was written,
  as any copy would. Nothing in parmentier compares times: the cache, the
  checks and M3's `sync` all compare hashes. An updated file gets a new time,
  and an unchanged one keeps its own. Only M3's zip and image formats store
  times inside a file, and they use a fixed time (see [18.3](#183-output-formats)).
- Hooks see no clock. `math.random` is seeded from the build identity. The
  `json`, `yaml` and `ini` encoders sort their keys.
- A test builds the same recipe twice into two folders, and compares the
  paths, the bytes and the modes.

## 10. Hooks

Hooks use `mlua` 0.12 with the `luau` and `serde` features.

### 10.1 Hook points

Every hook belongs to a package or to one of its files:

| Hook        | Runs                                                        | Receives                                                       | Does                                                                                                                            |
| ----------- | ----------------------------------------------------------- | -------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------- |
| `transform` | After its source is fetched and checked, as it is placed    | `...`: the file's bytes, or for an archive, its names          | Returns the new bytes as a string, or the names to keep as a list                                                              |
| `post`      | After every package is placed, in package order             | A read-write `tree`                                            | Reads, writes, copies, removes, renames, sets modes. Writes onto another package's file go through the collision policy (8.1). |
| `check`     | After every `post`, in package order                        | A read-only `tree`                                             | `error(msg)` stops the build with the package's name and `msg`                                                                  |

These three points cover the brief's four. The brief's `generate` returned
files that went through the collision policy. A `post` hook's writes now do
too. The brief's `post_place` is `post`. The brief's `pre_publish` was both a
last edit and a last check. It is `check`, run after every edit, so it sees the
final tree.

A `transform` on a file placed `to` a path gets that file's bytes, the
member's with `member`. On an `unpack`, `extract`, `folder` or a Generator's
placement it gets the archive's names: files as `dir/file`, folders as
`dir/`. It returns the names to keep; a name the archive does not hold is an
error. Parent folders of kept files are made anyway.

```yaml
transform: return (...):gsub("autoboot=0", "autoboot=1")
transform: |
  local keep = {}
  for _, name in ipairs(...) do
    if not name:match("%.txt$") then table.insert(keep, name) end
  end
  return keep
```

A byte `transform` is cached by the identity of its hook and its input: the
cache records `transforms/<hook>/<input>` → the output's SHA-256. Its seed
depends on the same two only (10.3), so the same input and the same hook
always give the same output, whatever the rest of the recipe.

### 10.2 What a script can use

Nothing else exists in a script's environment:

- `tree:read(p)`, `tree:write(p, s)`, `tree:copy(a, b)`, `tree:remove(p)`,
  `tree:rename(a, b)`, `tree:exists(p)`, `tree:glob(pattern)`, `tree:size(p)`,
  `tree:mode(p [, m])`, `tree:owner(p)` (the package's name). Every path is parsed as a `TreePath`,
  so `..` is refused, and `/etc/passwd` is a path of the tree, not of the host.
  `glob` returns the files' paths, sorted, ignoring case on FAT profiles.
  `remove` and `rename` take files and folders. `mode` takes permission bits,
  at most `0o777` (511: Luau has no octal literals).
  In `check`, the calls that change the tree raise an error.
  `tree:copy` copies a blob without loading it into Luau, so large files do not
  count against the memory limit. `tree:write` stores the bytes in the cache as
  a blob. Files never pass through the host filesystem by path.
  What a hook writes, copies or renames belongs to its package. A hook
  rewriting its own package's file replaces it; another package's goes
  through the policy.
- `log.info(...)` and `log.warn(...)`. They go to the `Observer`, labelled
  with the package: `info` to `Observer::info`, `warn` to `Observer::notice`.
  `print` is `log.info`.
- `json.encode`, `json.decode`, `yaml.encode`, `yaml.decode`, `ini.encode`,
  `ini.decode`. Encoders sort keys. `json.encode` is pretty-printed, two
  spaces, ending with a newline. `yaml.decode` reads with the recipe's budget.
  The INI codec is in parmentier, not a dependency. It reads sections,
  `key=value` lines, and whole-line `;` and `#` comments, and refuses
  anything else, a section twice, or a key twice in a section. Keys before
  the first section are in the section `""`. Decoded tables remember the
  order of their sections and keys (in their metatable), so `ini.encode`
  writes them back in that order; keys added later follow, sorted. Comments
  are not kept.
- `sha256(bytes)`, returning 64 lower-case hex digits.
- The Luau standard libraries `string`, `table`, `math`, `utf8`, `buffer` and
  `bit32`. Everything else is removed: `os`, `io`, `debug`, `coroutine`,
  `loadstring`, `load`, `require`, `getfenv`, `setfenv`, `collectgarbage`,
  `gcinfo`, `newproxy`. With no clock and a fixed seed, a script gives the
  same result on every run. One exception: `tostring` of a table or function
  shows its address, which changes between runs. Do not write it.

Luau's `pairs` order over string keys does not change between processes: the
string hash has no random seed (checked in M2).

### 10.3 Sandbox settings

For every hook run:

1. A new `Lua` is made with only the libraries above, and the removed globals
   are deleted.
2. `math.randomseed` is called with the first 4 bytes of the seed (Luau takes
   a 32-bit seed). Then `math.randomseed` is removed. The seed is
   `SHA-256(build identity ∥ hook identity)` for `post` and `check`, and
   `SHA-256(input ∥ hook identity)` for a `transform`, where the input is the
   file's SHA-256 or the SHA-256 of the archive's names.
3. `sha256` and the codecs are installed.
4. `Lua::sandbox(true)` is enabled. Globals and libraries become read-only and
   the script gets its own environment.
5. `set_memory_limit` is set to `limits.hook_memory` (256 MiB by default).
   Going over stops the hook with "sd › sphaira: post hook used more than
   256 MiB".
6. An interrupt callback counts ticks. Luau calls it at function calls and loop
   back-edges, not at every instruction. Past `limits.hook_ticks`, the hook
   stops with "sd › sphaira: post hook ran too long: it may loop forever".
7. `tree` and `log` are installed, read-only, for this run only: they borrow
   the tree and stop working when the run ends.

**The tick default, measured.** A release build runs about 100 million ticks
a second on a tight loop. Editing a 200,000-line text file took 1.4 million
ticks. The default stays 100,000,000: about a second of a loop that never
ends, and seventy times the heaviest realistic hook.

A hook's identity is the hash of its script. It is part of the build identity.
A `{path: FILE}` script is read while planning, so `parm check` finds a
missing script.

Errors name the hook point and the script's line, from the error itself or,
for an error raised by the API, from the traceback:

```
error: sd › a (line 7): post hook, line 3: /x is not in the tree
error: sd › a (line 7): check hook: payload missing          # error(msg, 0)
error: sd › a (line 7): post hook hooks/fix.luau, line 1: boom
```

## 11. Generators

wiiform's `Kind` trait lets a device add one settings key, with the files,
named folders and made folders that key implies. parmentier generalizes it.
A host crate writes Generators, and each adds one key to targets.

Generators are **static**: known when the host is built, never registered at
run time. A recipe is read with them as a type:

```rust
let recipe = Recipe::parse_with::<(Apps, Bootmii, Rvloader)>(text)?;
let schema = schema::json_schema_with::<(Apps, Bootmii, Rvloader)>();
let recipe = Recipe::parse(text)?;              // no Generators: `Recipe<()>`
```

```rust
pub trait Generator: 'static {
    /// The target key, such as `apps`.
    const KEY: &'static str;
    /// The key's value, as the recipe gives it.
    type Settings: DeserializeOwned + JsonSchema + Debug + Send + Sync;

    /// Turns the settings into packages. Pure: no I/O.
    fn plan(settings: &Self::Settings, cx: &mut PlanCx<'_>) -> Result<Vec<PackagePlan>>;
}

/// `()`, or a tuple of up to eight Generators.
pub trait Generators: 'static { fn keys() -> Vec<&'static str>; /* read, schemas */ }

/// A placement only a Generator knows.
pub trait Place: Debug + Send + Sync {
    /// Where the archive's files and folders go: the listing, its paths now
    /// paths in the tree. The archive is listed, not read.
    fn place(&self, listing: &Listing) -> Result<Listing, String>;
    /// Checks the final tree, such as "apps/<key>/ holds boot.dol". Runs after
    /// the package's `check` hook.
    fn check(&self, tree: &Tree) -> Result<(), String> { Ok(()) }
    /// A canonical form, part of the build identity.
    fn describe(&self) -> serde_json::Value;
}
```

**Why static.** The M0 design read a registry's keys through `erased-serde`,
"line numbers to be confirmed in an M1 spike". The spike refuted it: erasing
the deserializer turns the inner error into text, and serde-saphyr then
places it at the start of the Generator's key. The true line survives only
inside the message, repeated. A target is instead read by a visitor of its
own. It takes `profile`, `collisions` and `packages`, and hands any other key
to the Generators, which read their `Settings` straight from serde-saphyr.
Errors inside a Generator's key keep their exact line, as a core key's do, and
parmentier needs no `erased-serde` of its own. A key no Generator takes is refused at its own
line: "unknown key `appz`: a target takes profile, collisions, packages,
apps". The cost: `Recipe` and `Target` take a type parameter, `G = ()`.

Most Generators are a kind of package: the same sources, `files`, hooks and
collision override, with a different placement and a few keys of their own.
parmentier-core provides the type for that:

```rust
/// A Generator's packages, by name, in recipe order.
pub type Packages<E> = Entries<Name, Package<Archive, E, RelativePath>>;
```

`Package<M, E, F>` is the core's package with another main source `M`, the
Generator's own keys `E` flattened beside it, and `files` keyed by `F`. The
core's packages are `Package<Main, NoKeys, FilePath>`. In `Packages<E>`:

- `Archive` is any source but inline text, with `sha256` and `transform`,
  and no placement: the Generator places it.
- `E`'s keys are found through serde: its derived `Deserialize` names them, so
  an unknown key is still refused, with no list written by hand.
- `files` keys are `RelativePath`s below the package's folder, such as
  `boot.dol`.
- The schema names the package after `E`. A Generator chooses that name with
  `#[schemars(rename = "App")]` on its keys type; the core's `NoKeys` is
  named `Package`.

`PlanCx::package(entry, place, root)` plans one such package: the main
source with `Op::Place(place)`, `files` below `root`, and the hooks. Settings
that are not packages, such as wiiform's `bootmii`, use any type, and
`PlanCx::files(name, files)` plans a package of files from any `files`
source. `PlanCx` gives the target's name and profile, and no I/O.

[docs/generators.md](docs/generators.md) is the guide for writing one.

A target needs `packages` or a Generator's key. `packages` come first, then
each Generator's packages in the order its key is written. Package names are
unique across a target: two packages named `x`, one in `packages` and one in
`apps`, stop the planning.

**The proof**: `examples/apps-generator` provides `Apps`, with
`Settings = Packages<AppKeys>`:

```yaml
targets:
  usb:
    profile: fat32
    apps:
      cleanrip:
        github: { repo: emukidid/cleanrip, tag: 2.4.1, asset: CleanRip-v2.4.1.zip }
        sha256: 0a680f02f14faa75b995bbcd0850bbde411f10e56d787433b8bef28bf405b00f
      project+:
        github: *pplus
        folder: "*/apps/project+"
      nintendont:
        files:                         # keys are relative to apps/nintendont/
          boot.dol: { github_file: { repo: FIX94/Nintendont, commit: *nintendont, path: loader/loader.dol } }
```

Its `Place` finds the archive's one folder holding `boot.dol` or `boot.elf`,
and makes it `apps/<key>/`; a file outside that folder is an error. `folder`,
its one extra key, chooses the folder instead, and the rest of the archive is
left out. Its `check` makes sure `apps/<key>/boot.dol` or `boot.elf` exists
after the hooks, for archives and `files` alike. This is wiiform's
`app_folder` and `with_boot_file`. Its tests build a recipe with `apps` and
`packages` through the full pipeline, check that errors keep their lines,
and check that the schema holds `apps` and agrees with the parser.
Its binary, `apps-parm`, is parmentier's command with `apps`, made with
`parmentier::main::<(Apps,)>`; `apps-parm schema` prints that schema.

## 12. Errors

The library uses `thiserror`. The CLI wraps errors with `anyhow` to add
context. Every error the user sees says where in the recipe it comes from:

```rust
pub struct Error { pub at: Option<Location>, pub kind: ErrorKind }
pub struct Location { pub target: Option<Name>, pub key: Option<&'static str>, pub package: Option<Name>, pub file: Option<FilePath>, pub hook: Option<HookPoint>, pub line: u32, pub column: u32 }
```

`key` is `packages`, or a Generator's key such as `apps`. Shown as:

```
error: sd › hekate (line 18): the release CTCaer/hekate v6.5.6 has no asset matching hekate_ctcaer_*_Nyx_1.9.6.zip
error: sd › emummc › /atmosphere/hosts/emummc.txt (line 30): the file does not match its SHA-256
       expected 51c031bbde08df34bd8ebc859b9bb8b635cd406d9fb57f83f17b25b88fdc04b1
       got      9e2c…
error: usb › apps › nintendont (line 12): /apps/nintendont holds no boot.dol or boot.elf
error: sd › sphaira (line 40): post hook, line 2: /switch/x.ini is not in the tree
```

When an error names a line, the CLI also shows that line of the recipe, with
[annotate-snippets](https://crates.io/crates/annotate-snippets), the renderer
serde-saphyr already uses. The library only gives the line and column; the
CLI holds the recipe's text and renders. Colours only on a terminal, and never
with `NO_COLOR`:

```
error: /a:b: "a:b" holds ':', which FAT32 cannot store
 --> recipe.yaml:6:7
  |
6 |       p: {inline: hi, to: "/a:b"}
  |       ^^^^^^^^^^^^^^^^^^^^^^^^^^^ sd › p
```

`--no-snippet` turns this off, so a decrypted recipe's lines never reach a
terminal or a log: the error then names only its line, as above. Parse errors
carry no `sd › p`, and a package's own keys point at its first line (see
[3.2](#32-from-yaml-to-types)).

No `unwrap` or `expect` outside tests. Clippy enforces it (`unwrap_used` and
`expect_used`, with `allow-unwrap-in-tests` and `allow-expect-in-tests`).

## 13. Command line

```
parm build RECIPE -o OUT [--target NAME] [--offline] [--base DIR] [--no-snippet]
parm check RECIPE [--base DIR] [--no-snippet]
parm schema
parm cache path
parm cache gc [--older-than DAYS]
parm cache verify
```

- `build` runs every phase, for every target or for `--target`. Notices go to
  stderr. Exit code 0 on success, 1 on any build error, 2 on a usage error.
- `check` runs parse and plan. It prints one line per placement.
- `schema` prints the JSON Schema of the core, without Generators.
- `cache` needs `PARMENTIER_CACHE`. Without it, `cache path` says no cache is set
  and exits 1.

`RECIPE` may be `-` for stdin, so an encrypted recipe can be piped from
`sops decrypt`. Relative paths start at the recipe's folder, or at the current
folder for stdin. `--base DIR` sets that folder explicitly. Add `--no-snippet` there, so errors do not show the decrypted
lines (see [12](#12-errors)).

## 14. Security summary

- Downloads use HTTPS, follow at most five redirects (each HTTPS, with no
  user, password or fragment), and give up connecting after 30 seconds. This is
  wiiform's client. A `url` alone may use plain HTTP, for servers that offer
  nothing else: its `sha256` is required, so the network can stop the
  download but not change the file. Its redirects may go to HTTP or HTTPS, but
  once on HTTPS, never back.
- A `url` cannot be fetched without its `sha256`. This is checked when the
  recipe is read, not after downloading.
- Zip-slip, RAR path traversal and archive links are refused before anything is
  written.
- Archive members and totals have size limits, counted while copying.
- Setuid, setgid and sticky bits never reach the output.
- `inline_xz` uses a 128 MiB dictionary limit, as wiiform does.
- Hooks run sandboxed, with memory and time limits. They see no host path and
  no network.
- The output folder must not exist. Publishing never replaces anything.
- The YAML parser has wiiform's budget (depth, nodes, aliases).

## 15. Dependencies

The brief's set, as wiiform uses them: `reqwest` (blocking, rustls), `zip`,
`rars`, `globset`, `schemars`, `serde`, `serde-saphyr`, `serde_json`, `sha2`,
`sha1`, `lzma-rust2`, `base64`, `hex`. Also `mlua` (`luau`, `serde`), `sevenz-rust2`,
`thiserror` in the core, and `clap` and `anyhow` in the CLI.

Added, and why:

| Crate                 | Why                                                                                                                          |
| --------------------- | ---------------------------------------------------------------------------------------------------------------------------- |
| `rustix`              | The `NOREPLACE` rename, the non-blocking open, modes and times, without `unsafe` and without libc calls by hand. wiiform-cli uses it too. |
| `tempfile`            | The staging folder and the cache used for a single build, removed even on error.                                            |
| `mlua`                | Luau hooks (M2), with the `luau` and `serde` features. Luau is built from source by `luau0-src`: a C++ compiler is needed. |
| `unicode-normalization` | NFC comparison of paths on `fat32` and `exfat`.                                                                            |
| `nnn`                 | Checked newtypes: the validators, their messages, the conversions and the derives in one place (see [3.1](#31-exact-types)). |
| `derive_more`         | `Display` for newtypes, so none is written by hand.                                                                          |
| `sevenz-rust2`        | 7z archives, pure Rust. `aes256` is on only so an encrypted archive is named as such; it is refused, never decrypted.       |
| `semver`              | M3 only: tag ranges in the lockfile. wiiform uses it.                                                                        |

For tests only: `jsonschema` (the agreement test), `rcgen` and `rustls` (the
local HTTPS server and its certificate), `zip` with writing and `rars` with
`write`, and `sevenz-rust2` with `compress` (fixture archives built in code),
`tempfile`.

wiiform also uses `libc` for `O_NONBLOCK`. rustix replaces it.

## 16. Licenses of dependencies

parmentier is 0BSD, and stays usable by anyone, closed or open. Every crate it
links must have a permissive license.

**Allowed**: MIT, MIT-0, Apache-2.0, Apache-2.0 WITH LLVM-exception, BSD-2-Clause,
BSD-3-Clause, ISC, Zlib, 0BSD, Unlicense, CC0-1.0, BSL-1.0, Unicode-3.0, and
CDLA-Permissive-2.0 (the data license of the WebPKI root certificates).

**Refused**: GPL, LGPL, AGPL, and any license not on the list until it is
reviewed. MPL-2.0 is not allowed by default (N8).

**How it is enforced**: `deny.toml` lists the allowed licenses, and
`cargo deny check licenses` runs as a mise task and in CI. A new dependency
that fails it is either replaced or added to this document with its reason.
`cargo deny` is a tool run by developers, not a dependency.

**Today's set**, from the versions wiiform locks:

| Crate                        | License                                         | Note                                                                 |
| ---------------------------- | ----------------------------------------------- | -------------------------------------------------------------------- |
| rars 0.13                    | Apache-2.0                                      |                                                                      |
| lzma-rust2 0.26              | Apache-2.0                                      |                                                                      |
| sevenz-rust2 0.29, ppmd-rust, aes, cbc | Apache-2.0, or MIT/Apache-2.0                   | Checked with `cargo deny` when added                                 |
| zip 9                        | MIT                                             |                                                                      |
| globset 0.4                  | Unlicense OR MIT                                |                                                                      |
| serde-saphyr 3               | MIT OR Apache-2.0                               |                                                                      |
| schemars 1                   | MIT                                             |                                                                      |
| reqwest 0.13, rustls 0.23    | MIT OR Apache-2.0; Apache-2.0 OR ISC OR MIT     |                                                                      |
| ring 0.17                    | Apache-2.0 AND ISC                              | TLS crypto, if chosen (N7)                                           |
| aws-lc-rs, aws-lc-sys        | ISC, Apache-2.0, MIT, BSD-3-Clause (combined)   | rustls's default crypto; also needs a C toolchain to build (N7)      |
| rustix 1                     | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |                                                                  |
| sha1, sha2, base64, hex      | MIT OR Apache-2.0                               |                                                                      |
| thiserror, anyhow, clap, tempfile | MIT OR Apache-2.0                          |                                                                      |
| mlua 0.12, luau0-src, and Luau itself | MIT                                    | Checked when added in M2                                             |
| nnn 1.4, nnn-macros          | WTFPL                                           | Permissive. Allowed for these two crates only, in `deny.toml`        |
| erased-serde, serde-value, ordered-float, bstr | MIT, or MIT OR Apache-2.0     | Brought by mlua's `serde` feature                                    |
| jsonschema (test)            | MIT                                             |                                                                      |

## 17. Tests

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
  encrypted and multi-volume RARs, oversized members, lying size headers, and
  setuid bits.
- Collision tests cover package order, per-package overrides, hooks writing
  onto another package's file, and case folding per profile.
- `cargo deny check licenses`.
- Hook escape tests (M2, `hooks/tests.rs` and `tests/hooks.rs`): every
  removed global is nil, and calling `io`, `os`, `debug`, `coroutine`,
  `loadstring`, `getfenv` and `require` fails; `tree:read("../x")`,
  `tree:read("/etc/passwd")` and a `\` in a path; an endless loop and endless
  recursion; a memory blow-up; `string.rep` with a huge count; writing to a
  library; a global one hook sets is not seen by the next; every changing
  call from a `check` hook. Also: the seed's determinism, the codecs, each
  `tree` call, transforms of bytes and of listings, and two builds with
  `math.random` giving the same files.
- The switch example has a `post` and a `check` hook, so the determinism test
  runs hooks.
- `examples/apps-generator`: a full-pipeline build with `apps`, errors with
  their lines, and the schema's `apps` fragment against the parser.

`cargo test`, `cargo clippy --all-targets` and the determinism test must pass
at the end of M1 and M2.

## 18. M3 design notes

Written before M1, to shape it. What M3 built is described in each section.

### 18.1 Lockfile

Built in M3. `parmentier.lock` sits in the recipe's folder and holds a table
per recipe file, `[recipe."settings.yml"]`, with arrays of entries for
`github`, `github_file` and `github_tree` sources. Other sources pin
themselves in the recipe. Entries are sorted, so a change is a small diff.

- **`github`:** keyed by the recipe's `repo`, `tag` and `asset`. It records
  the resolved tag, the asset's name, its URL and its SHA-256.
- **`github_file`:** keyed by `repo`, `commit`, `path` and `branch`. It records
  the git blob (hash and size) and the SHA-256.
- **`github_tree`:** keyed by `repo`, `commit` and the glob. It records each
  matched file: path, git blob, whether it is executable, and SHA-256.

A tag is exact, `latest` (the release GitHub marks as latest), or a semver
range. A range takes the highest release whose tag reads as a version
(`v1.2.3`, `1.2.3`, `1.2` as 1.2.0), among the newest 1000, skipping drafts,
and the releases GitHub marks as prereleases unless the range names a
prerelease itself.

An entry is used when the recipe's `sha256`, if any, agrees with it.
Otherwise the source is resolved again, or, with `--locked`, the build stops
with "run parm lock". A locked source downloads straight from its URL:
GitHub's API is never asked. A file's download is checked against both its git
blob and its SHA-256.

Two changes from the notes above:

- The lock records no hash of the recipe, nor a time. Each entry is matched
  to its source instead, so a recipe edited by Renovate only resolves the
  sources that changed.
- The lock does not seed `math.random`. The build identity already holds every
  file's SHA-256, which the lock decides.

### 18.2 `sync`

Built in M3, as `parm diff` and `parm sync`, in `card.rs` (core) and
`card.rs` (CLI). The decision log's M3 rows say what was agreed; this is how.

**The manifest.** `.parmentier/manifest.json` at the card's root, written by
each sync, last, through a temporary file renamed over the old one. JSON,
keys sorted:

```json
{
  "parmentier": 1,
  "target": "sd",
  "identity": "…",
  "packages": { "ctgp-dx": { "part": "mk8" }, "hekate": { "version": "6.5.6" } },
  "folders": { "/bootloader": "hekate" },
  "files": {
    "/bootloader/hekate_ipl.ini": {
      "package": "hekate", "sha256": "…", "mode": 420,
      "size": 20, "modified": 1798022916132289291,
      "kept": { "changed": "…" }
    }
  }
}
```

`sha256` and `mode` are the recipe's file. `kept` is the card's own version a
sync kept instead (`"removed"`, or `{"changed": sha256}`). `size` and
`modified` (nanoseconds since 1970) are the card's file as the sync left it.

**Comparing.** `compare` builds the target's tree as `build` does, without
writing it, then looks at every path of the tree or of the manifest, and only
those: other files on the card are never read. For each, the recipe's file
now (T), the manifest's (M, and what the card held, M′) and the card's (C):

| T    | M    | C                      | State                    |
|------|------|------------------------|--------------------------|
| some | none | none                   | added                    |
| some | none | = T                    | adopted                  |
| some | none | other                  | conflict: another file   |
| none | some | none                   | nothing                  |
| none | some | = M                    | removed                  |
| none | some | other                  | conflict: dropped, changed on the card |
| = M  | some | = M′                   | nothing                  |
| = M  | some | other                  | kept (changed or removed on the card) |
| ≠ M  | some | = M                    | replaced                 |
| ≠ M  | some | = T                    | nothing                  |
| ≠ M  | some | other                  | conflict: both changed   |

Modes count on POSIX only. A card file whose size and time match the
manifest's is taken to be M′ without being read; `--verify` reads it anyway.

**Syncing.** Folders first. Each file is written to a temporary file in its
folder, synced, then renamed over the old one. Removals next, then the
folders the recipe dropped, when empty. The manifest last. A sync that stops
halfway leaves the old manifest: the next one sees the files it wrote as
changed on the card, and either finds them equal to the recipe's or reports
them.

### 18.3 Output formats

`build --format dir|zip|fat32-image`. `dir` is the default.

- **zip**: members in sorted order, no extra fields, a fixed deflate level,
  and the tree's modes. Every time is one fixed time: the lock's, or
  `SOURCE_DATE_EPOCH`, or the build's start. FAT and zip store times in
  2-second steps from 1980, so the time is rounded down to an even second, and
  any earlier time becomes 1980-01-01.
- **fat32 image**: an image file of a given `--size`, or the smallest size that
  fits. It needs a FAT writer, such as the `fatfs` crate (MIT), to be justified
  then. The volume ID comes from the build identity. Every time is the same fixed
  time as for zip, and files are added in sorted order, so the image is
  reproducible.

Both formats are written to a temporary file and renamed, like `dir`.

### 18.4 Format versions

Every recipe is `parmentier: 1` until a release changes the format. Format 1
is the one 0.1.0 reads: from then on, it changes only by additions a format 1
recipe never held. The manifest, the kept texts and the lock carry their own
version, frozen the same way.

[serde-versioning](https://crates.io/crates/serde-versioning) was considered
for later formats. It tries each version on the whole document. That loses
every line number, and a recipe broken for the new format could be read as an
older one without a word. Instead, `parmentier:` picks the version, and each
older format converts to the next with `TryFrom`, the chain idea
serde-versioning uses.

## 19. Decision log

Answers so far. Any of them can be reopened.

| #   | Question                          | Answer                                                                                                                                                                       |
| --- | --------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 1   | Collisions inside one package     | Always an error.                                                                                                                                                             |
| 2   | Empty folders                     | Kept from archives. A recipe cannot make one by itself. Generators and hooks can.                                                                                            |
| 3   | Modes                             | Archive permissions are kept, on every profile, except setuid, setgid and sticky (N6). A `mode` key may come later if needed. Hooks have `tree:mode`.                       |
| 4   | Modification times                | Not set: files have the time they were written. Only zip and image outputs (M3) use a fixed time (N10).                                                                      |
| 5   | Cache trust                       | Trust names. `parm cache verify` checks every blob.                                                                                                                          |
| 6   | `cache gc`                        | Partial files, and blobs unused for 30 days. `--older-than DAYS`.                                                                                                            |
| 7   | Limits                            | Defaults as proposed. A top-level `limits:` key may change them, and is part of the build identity.                                                                          |
| 8   | FAT names                         | Reserved names and trailing dots or spaces are refused. Paths are compared in NFC, names kept as written.                                                                    |
| 9   | Floating refs                     | Refused until M3.                                                                                                                                                            |
| 10  | Name                              | `parmentier` for the project, the crates and everything in files or the environment. `parm` for the command only, so a recipe never reads "param".                         |
| 11  | `coroutine`                       | Not available.                                                                                                                                                               |
| 12  | Switch example                    | sys-patch gets `/config/sys-patch/config.ini` with its documented defaults. Atmosphère's hbmenu moves to `/switch/hbmenu.nro`, where sphaira would put it.                  |
| 13  | Asset globs                       | Accepted.                                                                                                                                                                    |
| 14  | Several targets                   | No `--target` builds every target, one folder each. `--target NAME` builds one.                                                                                              |
| N1  | Hook writes and collisions        | Through the collision policy, so a strict target stays strict.                                                                                                               |
| N2  | Default placement                 | None. Every main source names its placement, `unpack: /` included. Stricter is better.                                                                                       |
| N3  | Package order                     | The order written, documented. Only collisions show it.                                                                                                                      |
| N4  | Hooks per point, modules          | One hook of each kind per package. No modules, no `require`. Hooks are discouraged and stay small.                                                                          |
| N5  | Script-only packages              | Allowed.                                                                                                                                                                     |
| N6  | Special mode bits                 | Dropped.                                                                                                                                                                     |
| N7  | TLS crypto                        | `ring`, if reqwest 0.13 allows choosing it.                                                                                                                                  |
| N8  | MPL-2.0                           | Refused. If a crate that cannot be replaced needs it, stop and ask.                                                                                                          |
| N9  | Name                              | `parmentier` (see 10).                                                                                                                                                       |
| N10 | Times                             | As 4. Equality of two builds means the same paths, bytes and modes.                                                                                                          |
| N11 | Hook scripts                      | Luau text in the recipe, or a local `path` for editor checks. No remote scripts, no `with`.                                                                                 |
| N12 | Cache variable                    | `PARMENTIER_CACHE`. `parm` is only the command's name.                                                                                                                       |
| —   | Recipe shape (review comment)     | A map of named packages per target, each owning its hooks. No list of entries, no target-level hooks.                                                                        |
| —   | Licenses (review comment)         | Permissive only, checked by `cargo deny` (see [16](#16-licenses-of-dependencies)).                                                                                           |
| M1  | Blobs when copied                 | Trusted, as the cache trusts names (5): a whole file is not hashed again when the tree is written. Zip members must hold the size their archive states.                     |
| M1  | Folder modes                      | Every folder is `0755`, archive folders included. Only files keep their archive's permissions.                                                                               |
| M1  | `github_file` with a branch       | The cache's "checked" record is keyed by the path and the branch, so an offline build only trusts a file checked on that branch.                                             |
| M1  | GitHub token                      | `GITHUB_TOKEN` is sent only to URLs under the API's own URL, never to downloads.                                                                                             |
| M1  | `ring`                            | rustls 0.23.48 deprecates `ring::default_provider` for lacking post-quantum key exchange. Kept per N7: its replacement, aws-lc-rs, is outside the license allow list.       |
| M1  | posix on a case-blind disk        | A posix tree whose paths differ only by case cannot be written to a folder that ignores case, such as macOS's default. The build stops with an error naming the path.        |
| M1  | Fetch errors                      | Sources are fetched four at a time. The error reported is the one the recipe names first.                                                                                    |
| M1  | Types and flatten                 | Types read the recipe directly, with flattened sources (see [3.2](#32-from-yaml-to-types)). Positions inside a package's own keys are the package's line (its key and name from M4). Fewer types win.  |
| M1  | `x-` keys                         | Allowed at the recipe's top level only, and ignored.                                                                                                                         |
| M2+ | `x-` keys in targets and packages | Any `x-` key, not one fixed `x-meta`: one rule everywhere, and a version sits beside the source it describes, where Renovate's comment can track it. `files` entries stay strict. |
| M1  | Inline sources                    | `inline` is text, `inline_b64` and `inline_xz` are bytes. None takes `sha256`: the recipe holds the bytes.                                                                  |
| M1  | `sha256` per source               | Required on `url`, optional on `path`, `github` and `github_file`, refused on inline sources.                                                                                 |
| M1  | Versioning                        | Stays 1. serde-versioning deferred (see [18.4](#184-format-versions)).                                                                                                      |
| M1  | Parsed newtypes                   | Paths, `Commit`, `Base64` and `ByteSize` are nnn newtypes with a parsing function (nnn 1.4). `Sha256` stays plain: it is made by hashing too, and `unsafe` is forbidden. |
| M2  | Static Generators                 | Known at build time, read as a type: `Recipe::parse_with::<(Apps,)>`. The erased registry lost line numbers (see [11](#11-generators)). parmentier no longer uses `erased-serde` (mlua's `serde` feature still links it). |
| M2  | Generator packages                | `Packages<E>`: an `Archive` source the Generator places, its keys `E` (found through serde), `files` relative to the package's folder. `packages` come first, then Generator keys in order. Names are unique in a target. |
| M2  | Hook input                        | A `transform` gets `...` and returns its result. Archives give names, folders ending with `/`, and the hook returns those to keep.                                         |
| M2  | Seeds                             | 32 bits, as Luau takes. `post` and `check`: build identity and hook. `transform`: input and hook, so its cache holds.                                                       |
| M2  | `hook_ticks`                      | Stays 100,000,000 after measuring (10.3).                                                                                                                                  |
| M2  | Hook writes                       | A hook's writes belong to its package. Its own files are replaced; another package's go through the policy. `remove` takes any file or folder.                            |
| M2  | INI                               | Sections and `key=value` only, in order; duplicates refused; comments dropped. hekate's `{caption}` menu lines are not read: a recipe that needs them writes the whole file. |
| M2  | Schema names                      | A Generator's package is named after its keys type, which the Generator renames: `App` for `apps`.                                                                        |
| M2+ | 7z archives                       | Read with `sevenz-rust2` and unpacked into the cache, as solid RARs are, with RAR's checks. For mods that ship only as .7z, such as CHAO5. |
| M2+ | `google_drive` source             | A source of its own rather than a `url`: it builds the URL, skips the virus-scan page, and names a quota page instead of reporting a SHA-256 mismatch. `sha256` is required. |
| M2+ | `github_tree` source              | A glob over a commit's files, read as an archive: per-version files (FPSLocker configs) arrive with a commit bump, unlisted. No `sha256`: every file is checked against the commit. Main source only. |
| M2+ | wiiform integration             | On a branch of wiiform itself, its `parmentier-core` a path dependency on this checkout. wiiform takes parmentier's format: `sd:` and `usb:` are targets, with `packages:` for `bundles:`, and `apps`, `bootmii` and `rvloader` as wiiform's Generators. The 7z, Drive, `x-` keys and `github_tree` work was merged into `main` first. |
| M2+ | Derived files                     | A Generator may plan files computed from fetched, verified inputs (`PlanCx::derived` with a `Derive` object), for wiiform's RVLoader saves, and may check the final tree as a `Place` does. The inputs' hashes and `describe()` enter the build identity; the files follow the collision policy. wiiform adds `nand.bin` and `keys.bin` itself after parmentier publishes `sd/`. |
| M2+ | Hosts' own formats            | A host that reads targets in its own format, such as wiiform's `sd` and `usb` keys, gives them with `Recipe::from_targets`, checked as `parse_with` checks. `Target::erased` lets one recipe hold targets read with different Generators (`bootmii` only on `sd`, `rvloader` only on `usb`): after reading, the Generators' type only shapes the schema. |
| M3  | Lockfile                          | Kept. Not everyone tracks versions with Renovate, so the lock also resolves floating versions (see M1 below). |
| M3  | macOS litter and the archive bit  | parmentier never cleans a card on its own: no removing `._*` or `.DS_Store`, no clearing the archive bit. It writes with plain file calls, which make no `._*` files. Files it does not own are left alone. |
| M3  | Images and zips                   | Not in M3: nothing needs them. A diff never looks inside them: it compares the tree built from the recipe (from the cache, or downloaded again) with the card. |
| M3  | What the lock resolves            | A `github` tag may be `latest` or a version range such as `^1.12`, and an asset a glob. The lock records the tag, the asset's name, its URL and its SHA-256, and each `github_file` and `github_tree` file's git blob. `parm lock` writes what is missing; `parm update [PACKAGE…]` resolves again; `build` locks what is missing and never moves what is locked; `build --locked` stops instead. Inline sources are never locked. |
| M3  | The lock's shape                  | One `parmentier.lock` per folder, in TOML: `[recipe."settings.yml"]` with arrays of entries (`[[recipe."settings.yml".github]]`…), sorted. A recipe from stdin needs `--lock-as NAME`, or builds without a lock. |
| M3  | Parts of a target                 | A target may split its packages into named `parts`, which all go in its tree. A `Part` is its own type, not a target: packages and Generator keys, but no profile, no `collisions` and no parts of its own, so the type is not recursive. Two parts, or a part and the target, writing one path is an error, whatever `collisions` says. Errors and `sync` name the part: "sd › mk8 › ctgp-dx". |
| M3  | A card never synced               | Files identical to the tree's are adopted silently. A different file is a conflict, settled like any other (see the next row). Nothing else is touched. |
| M3  | Card and recipe disagree          | The manifest is the last state both agreed on. Only the recipe changed: replaced. Only the card changed: kept, and said. Both changed, or dropped by the recipe and changed on the card, or an unowned file in the way: a conflict, and `sync` stops before writing. `parm diff RECIPE CARD` lists the states by part and package, `--content` adds unified diffs of text files (`similar`, Apache-2.0). `--take recipe\|card` settles all conflicts, `--take recipe:PATH` one. A file settled for the card is not reported again until the recipe changes it. |
| M3  | What `sync` prints                | The changes by package ("sphaira 1.1.4 → 1.1.5: 2 files replaced", with `x-version`), then it makes them without asking. `-q` prints only the totals, `-v` every file. `--dry-run` only prints. |
| M3  | An asset without a digest         | Not asked, decided while building the lock: a release asset GitHub states no SHA-256 for, with none in the recipe, is locked with the SHA-256 of its first download, and a notice says so. Without a lock, it still needs a `sha256` in the recipe. Open to change. |
| M3  | Parts, as built                   | Not asked, decided while building parts. A part's packages come after the target's own and its Generators'. Package names differ across the whole target, parts included, so `parm update NAME` and hooks name one package. Two parts placing the same file (same bytes and mode) is fine, as with `collisions: error`. `tree:owner(p)` gives the package's name, without its part. |
| M3  | Sync, as built                    | Not asked, decided while building `sync`. `build` writes no manifest: a card built and copied by hand is a card never synced. A card file whose size and time are those the last sync recorded is not read again, as rsync does; `--verify` reads all. A file kept for the card that the recipe then drops is a conflict, since the card's version is not the recipe's. `--target` defaults to the card's own target. `diff` never writes the lock; `sync` does, unless `--dry-run`. `x-version` is read as text or a number. |
| M3  | Diff and sync listings            | Asked: a fresh card listed thousands of files. `diff` and `sync` share three levels: `-q` the totals and the conflicts, the default by package, `-v` every file. Lines name states, the same in `diff` and `sync`: missing, outdated, dropped, in place (adopted), changed on the card and kept, conflict. By default, a package whose files all share a state prints only its header: "missing (11 files)". Under a header, a folder takes one line when it holds at least two files, all of that package and changed alike; the outermost wins, and `/` never does. Folders are compared whatever their case, so one shared by two packages never shows as one package's. A file whose text `--content` shows keeps its line. |
| M3  | `!!binary` scalars                | Found syncing a sops-decrypted recipe: sops prints a binary value as a `!!binary` scalar, and serde-saphyr decoded it even under an ignored `x-` key, failing on bytes that are not text. A `!!binary` scalar is now read as its base64 text: any bytes may sit under an `x-` key, and `inline_xz` or `inline_b64` take the scalar as written. `inline: !!binary aGk=` places the text `aGk=`, not `hi`. |
| M3  | Untracked files                   | Asked, the key's name proposed and not objected to. A target's `ignore` takes globs from the card's root (`*` stays in a folder, `**` crosses), matched whatever the case on FAT32 and exFAT; a glob matching a folder skips it unread. `diff --untracked` lists the card's files and empty folders that neither the tree, the manifest nor `ignore` know; `sync --prune` removes them, then the folders that leaves empty but the tree's. `/.parmentier` is never listed. A folder that cannot be read is an error naming it and `ignore`, rather than skipped: what the walk cannot see, it cannot vouch for. Parts take no `ignore`: it is the card's, not a group of packages'. |
| M3  | Conflicts, asked again            | Asked: a sync no longer stops on a conflict. It leaves the file as the card has it, says so, and syncs the rest; the manifest records the card's version as kept, so it is reported once, until the recipe changes the file again. A file the recipe dropped and the card changed is no longer the recipe's: `--prune` decides. `--force` takes back every file of the tree the card holds otherwise, conflicts and files kept before alike; `--take` stays for one file or every conflict. Planned after M3: a line-based three-way merge of text files, whatever their format, the card keeping what the last sync wrote, so that changes on different lines from both sides survive. |
| M3  | Adopting card files               | Asked: `parm adopt RECIPE CARD PATH...` prints one package placing the untracked files PATH names, a folder's all; the user pastes it, since a recipe may come through sops or stdin, and its layout is theirs. Inline by default: text as `inline` when it reads back exactly (checked by parsing the YAML written), with `newline: crlf` for CRLF files; any other file as `inline_xz`; at most 64 KiB. `--local DIR` copies the files beside the recipe and places them with `path`, refusing to replace a different file. The package is named after the first file (`nyx-ini`), or `--name`. Not done: a key-level merge of config files, left to the planned text merge. |
| M3  | macOS's `._` files from a sync    | Found on the Switch card: macOS gives everything a process writes the `com.apple.provenance` attribute, which `xattr -d` cannot remove, and on FAT32 and exFAT it keeps attributes in a `._` file beside each file and folder. A sync removed nothing of those, so each left thousands, which hbmenu lists as broken apps. `sync` now removes the `._` file beside each file and folder it writes, and the manifest, on FAT32 and exFAT on macOS: it is the sync's own doing, not the card's. Once removed, it stays gone until the file is written again. Other `._` files stay the user's, for `ignore` or `--prune`. |
| M4  | Before 0.1.0                      | Asked: every open item of parmentier ships in 0.1.0, on crates.io and as GitHub release binaries of `parm`; the wiiform integration comes after. No zip or image output (18.3). Error positions inside flattened package keys were tried again: `Spanned<T>` under `flatten` gets no position, as serde reads from its copy. Such an error now points at the package's key, with its name (3.2). Locking an asset without a digest on its first download stays. |
| M4  | Merging text files                | As planned in "Conflicts, asked again". A sync keeps the recipe's text files it places (UTF-8 without NUL, up to 64 KiB) in `.parmentier/texts.json.xz`, one xz-compressed JSON map by SHA-256, rewritten only when the set changes: one file, not thousands of small writes on FAT. A file both sides changed is merged with diffy (MIT or Apache-2.0) against the version the manifest records; the merge is written and recorded as the card's version, so the recipe's file stays the next ancestor. Changes on the same or adjacent lines, as in git, a missing ancestor or a file not text stay a conflict, left as on the card: no conflict markers, which would break a config a console reads. `--take card:PATH` refuses a merge. |
| M4  | Zip members' hashes               | Found timing `diff` on the Switch recipe: each one decompressed every zip member to hash it, CTGP-DX's 4 GB included, 24 s. Members are now hashed once, when an archive is first listed, and recorded in the cache by the archive's SHA-256; a diff then takes 1 s. Zips stay unpacked in place rather than copied into the cache as RARs are, which would double the space. A record that lies is caught when the member is copied, and `cache verify` drops the records. |
| M4  | Windows                           | `sys/windows.rs` offers what `sys/unix.rs` does, without `unsafe` (the workspace forbids it) and without a new dependency. Windows keeps no Unix modes: `set_mode` does nothing, and a `posix` tree built there has none. A folder cannot be synced on its own, and NTFS journals folders' entries itself: `sync_dir` does nothing. Windows never renames a folder over another folder; publishing checks that the output is free, then renames. Unlike `NOREPLACE`, a file made at the output between the check and the rename could be replaced: a race on a path the user chose, accepted. Tests read modes where the system keeps them; CI tests on Windows too, and lints Windows' own code there. `.gitattributes` keeps LF on checkout, since tests compare files byte for byte. |
| M4  | Releasing                         | As nnn and pud do: a tag `vX.Y.Z` runs `release.yml`, which checks the tag names the crates' version, builds the docs as docs.rs does, then makes the GitHub release from `CHANGELOG.md`'s section, with the recipe schema and `parm` for macOS (ARM, x86-64), Linux (glibc, x86-64, ARM, built on Ubuntu 22.04 for older glibc) and Windows (x86-64), built by taiki-e's actions. crates.io comes last, so a failed binary publishes no crate. `mise use github:vic1707/parmentier` takes the binary; binstall metadata lets `cargo binstall` and mise's `cargo:` backend do the same. The schema's URL is per release, so a recipe's `$schema` never moves under it. MSRV 1.93, sevenz-rust2's, checked in CI. Linux binaries are glibc, not musl: Luau is C++, and musl's C++ toolchains are not worth it while glibc builds run nearly everywhere. |
| M5  | Local folders                     | Asked: a `path` ending in `/` names a local folder, placed as an archive or a `github_tree` is (`unpack`, `extract`, `folder`, or `to` with `member`). The trailing `/` makes it explicit, as `/a/` already means a folder in the tree; the folder must exist as one. Everything it holds is placed, hidden files and macOS's `._*` and `.DS_Store` included: too many files is the recipe's to fix, with `extract`. Links and special files are refused, and names are checked as tree paths, then against the profile. Each file is placed on its own, so collisions, the card comparison, kept changes and merges work as for any file. Nothing is cached or locked: fetching reads and hashes the folder on each build and stores a small record of it, whose SHA-256 is the job's in the build identity, so a changed file changes it. `sha256` is refused on a folder, and a `files` entry stays one file. Executable files get 0755, others 0644, as git records them. `parm adopt --local` places the copies as one folder when they are two or more and all that folder holds; a folder holding more, such as files of another package, would place those twice, so the copies are then listed one by one. |
| M5  | Your own diff tool                | Asked: `--content` in the user's diff tool, such as nvimdiff or delta. `PARMENTIER_DIFF` names it, a personal setting: not a recipe key, nor a flag to repeat. Unset or empty, the unified diff stays. The command is split on spaces, the same on every system; a path with spaces needs a wrapper script. The tool gets each text file `--content` would show, one after the other, as two read-only copies, `card/NAME` then `recipe/NAME` or `merged/NAME`, in a temporary folder where it runs, so its headers name the sides. Copies, not the card's file: an edit in nvimdiff would land on the card but never in the recipe. Its exit status is ignored, as diff tools exit with 1 when files differ; a tool that cannot start is an error. |
| M5  | Plain HTTP downloads              | Asked: Sony's PS3 update server offers only `http://`. A `url` may use plain HTTP; nothing else may (GitHub, Google Drive, the API). Its `sha256` was already required, so integrity is unchanged: the network can only see the download or stop it. Redirects may go between HTTP and HTTPS, but never from HTTPS back to HTTP. `DownloadUrl` carries the rule, as `HttpsUrl` does for the rest. |
| M2  | A command for Generators          | The `parmentier` crate is also a library: `main::<G>` gives a program the whole command line, and `Cli` nests in a program's own. The core stays free of clap and printing. |
| M1  | Error snippets                    | The CLI shows the recipe's line with annotate-snippets, on by default, stdin included. `--no-snippet` turns it off, for decrypted recipes. miette was left out: more crates, for the same output. |

The brief asked for hooks declared with the full source model, `with`
parameters, and `require` of declared modules. N4 drops modules and
`require`. N11 drops the rest.

## 20. Open questions

None left for M4. New questions are added here as they come up.
