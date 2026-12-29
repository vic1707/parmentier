# parmentier

parmentier builds a folder, such as an SD card's contents, from a declarative
recipe. Every download is pinned by its SHA-256, in the recipe or in its
lock, so the same recipe always builds the same files. Nothing reaches the output until the whole tree is
fetched, placed and checked.

The project, its crates and its files are named `parmentier`. Its command is
`parm`.

```sh
parm build sd.yaml -o out/        # builds every target, one folder each
parm build sd.yaml -o card/ --target sd
parm check sd.yaml                # no download: lists what goes where
parm diff sd.yaml /Volumes/SD     # what a sync would change on the card
parm sync sd.yaml /Volumes/SD     # updates the card in place
```

## Install

```sh
mise use github:vic1707/parmentier   # parm, from the GitHub release
cargo binstall parmentier            # the same, through cargo-binstall
cargo install parmentier             # built from source: needs a C++ compiler
```

The GitHub releases hold `parm` for Linux and macOS (x86-64 and ARM) and
Windows (x86-64), and each release's recipe schema. A recipe can point its
editor at the schema of the version it was written for:

```yaml
# yaml-language-server: $schema=https://github.com/vic1707/parmentier/releases/download/v0.3.0/parmentier.schema.json
```

The library is [`parmentier-core`](https://docs.rs/parmentier-core), and
[`parmentier`](https://docs.rs/parmentier) the command line as a library, for
programs adding keys of their own (see [`docs/generators.md`](docs/generators.md)).

## Build from a checkout

Install the pinned tools, then build and test from the repository root.

```sh
mise install
mise run build
mise run test
mise run ci        # everything CI runs: formatting, Clippy, tests, licenses, typos, zizmor
```

`cargo run --bin parm -- --help` runs the command. Luau, used by hooks, is
built from source, so a C++ compiler is needed. parmentier runs on Linux,
macOS and Windows. Windows keeps no Unix modes: a `posix` tree built there
has none.

## A recipe

```yaml
# yaml-language-server: $schema=schema/parmentier.schema.json
parmentier: 1
targets:
  sd:
    profile: fat32                 # fat32, exfat or posix: path rules and size limits
    collisions: error              # overwrite (default), keep_first or error
    packages:
      atmosphere:
        github: { repo: Atmosphere-NX/Atmosphere, tag: 1.12.3, asset: "atmosphere-*+hbl-2.4.5+hbmenu-3.6.1.zip" }
        sha256: 1620efbe44ac8a5544457fbfdf77f4aedb15fc24f11b8893ad0c16dc5ad52146
        unpack: /
      emummc:
        files:
          /atmosphere/hosts/emummc.txt:
            url: https://nintendohomebrew.com/assets/emummc.txt
            sha256: 51c031bbde08df34bd8ebc859b9bb8b635cd406d9fb57f83f17b25b88fdc04b1
        post: tree:copy("/atmosphere/hosts/emummc.txt", "/atmosphere/hosts/sysmmc.txt")
    parts:
      mk8:                         # a game's files, on the same card
        packages:
          ctgp-dx:
            google_drive: 1ZI7vtjWWDpxB83WZhK5gbdr1kciom_ZS
            sha256: afa383df7a616ecb10f3ffdb1bdb3a306d2b17c0cd3a5d746c1f3eb125209841
            unpack: /
```

A target is a tree to build, such as a card. Its packages are placed in the
order written. A package has a main source and its placement, extra `files`,
and hooks.

A target's `parts` group its packages, say by game, and go in the target's
tree after its own packages. A part takes packages, a Generator's keys and
`x-` keys; it uses the target's profile and `collisions`. Package names differ
across the whole target. Two parts, or a part and the target, never place one
path: a different file there is an error, whatever `collisions` says.
Errors and hooks' logs name the part: `sd › mk8 › ctgp-dx`.

**Sources.** `path` for a local file, relative to the recipe; with a trailing
`/`, such as `path: files/app_data/`, for a local folder, placed as an
archive is: every file and folder it holds, hidden ones too, read again on
each build. `url` for an
HTTPS download, which needs `sha256`; plain `http://` works too, for servers
that offer nothing else, as the `sha256` still vouches for the file. `inline` for text, `inline_b64` and
`inline_xz` for bytes. `github: {repo, tag, asset}` for a release asset, whose
`tag` may be `latest` or a version range such as `^1.12`, and whose `asset`
may be a glob. `github_file: {repo, commit, path}` for a file of a
repository, checked against the commit. `github_tree: {repo, commit, path}`
for the files of a commit that the `path` glob matches, each checked against
the commit and placed as an archive's. `google_drive: ID` for a file shared
on Google Drive, which needs `sha256`. `sha256` is checked whenever it is
given.

**Placements.** `to: /file` copies the file, or one `member` of an archive.
`unpack: /folder/` unpacks a zip, RAR or 7z archive. `extract: {glob: /folder/}`
places the files the globs match. `folder: {from: glob, to: /folder/}`
places one folder of the archive.

**Hooks.** Small Luau scripts, in the recipe or in a file beside it.
`transform` changes a source before it is placed, `post` edits the tree once
every package is placed, and `check` reads the final tree and may stop the
build. They run in a sandbox that reaches the tree only, with limits on
memory and time. [`docs/hooks.md`](docs/hooks.md) lists what they can do.

[`examples/switch-basic.yaml`](examples/switch-basic.yaml) is a full Nintendo
Switch card. [`schema/parmentier.schema.json`](schema/parmentier.schema.json)
lets editors check recipes as you type; `parm schema` prints it.

Keys of your own, such as notes, YAML anchors or a package's version, start
with `x-`. The recipe's top level, targets, parts and packages take them,
and parmentier ignores them.

## The cache

Without `PARMENTIER_CACHE`, each build downloads into a temporary cache. Set
it to a folder to keep downloads between builds. `parm build --offline` then
uses the cache only. `parm cache gc` removes partial downloads and old files.
`parm cache verify` hashes every cached file again. The cache also records
the hashes of zip archives' files, so a `diff` reads none of them twice.

## The lock

`parmentier.lock`, beside the recipe, records what each GitHub source
resolved to: the release a `latest` tag or a range named, the asset a glob
matched, and each file's SHA-256. One lock serves every recipe of its folder.
A build then asks GitHub nothing, and `--offline` works for every source.

- `parm build` uses the lock and adds what it lacks. A build of every target
  also drops the entries the recipe no longer uses.
- `parm build --locked` stops instead, for CI.
- `parm lock RECIPE` resolves what the lock lacks, without building.
- `parm update RECIPE [PACKAGE…]` resolves again the packages named, or all
  of them: a `latest` tag or a range moves to the newest release.
- A recipe read from stdin, such as one decrypted by sops, needs
  `--lock-as NAME`, its name in the lock of the `--base` folder. Without it,
  it builds without a lock.

A release asset GitHub states no SHA-256 for, with none in the recipe, is
locked with the SHA-256 of its first download. Inline files are never written
to the lock.

## Cards

`parm sync RECIPE CARD` updates a card in place: a mounted SD card, or any
folder. It writes the recipe's files the card lacks or holds an older version
of, and removes those the recipe dropped. It never touches a file the recipe
did not place.

The card keeps `.parmentier/manifest.json`, what the last sync placed. With
it, each file is compared three ways, so a change on the card is told from
a change in the recipe:

- **Changed in the recipe only:** replaced.
- **Changed on the card only,** such as a config a homebrew rewrote: kept,
  and said.
- **Changed on both,** in a text file, on lines apart: **merged**. The card
  keeps both its changes and the recipe's, as `git merge` would. `--take
  card:/path` refuses the merge, `--take recipe:/path` takes the recipe's
  file instead.
- **Changed on both** otherwise (the same or adjacent lines, or not text), or
  dropped by the recipe and changed on the card, or another file where the
  recipe places one: a conflict. `sync` leaves it as the card has it, says
  so, and syncs the rest. `--take recipe:/path` takes the recipe's for one
  file, `--take recipe` for every conflict.

To merge, a sync keeps the recipe's text files it places, up to 64 KiB each,
in `.parmentier/texts.json.xz`: the last version both sides agreed on.

A file kept for the card is not reported again until the recipe changes it.
`sync --force` takes back every file the card holds otherwise, kept before or
in conflict: each file of the tree then ends as the recipe's.

A card never synced has no manifest: its files identical to the recipe's are
in place, and the first sync records them; different ones are conflicts. A card built with `parm build` and
copied by hand is one.

`parm diff RECIPE CARD` lists, by package, what a sync would change, with the
package's `x-version`; `sync` lists what it changes. A file is **missing**
from the card, **outdated** (the recipe changed it), **dropped** by the
recipe, **in place** (the card holds the recipe's file but no sync recorded
it yet: the next one does, without writing it), **changed** on the card and
kept, **merged**, or in **conflict**. A package whose files all share a state takes one
line, and so does a folder whose files are one package's and all share one:

```
sd › hekate 6.5.5 → 6.5.6: outdated (17 files)
sd › mk8 › ctgp-dx 1.1.1: missing (1120 files)
sd › lockpick-rcm: 1 missing, 1 in place
  in place /bootloader/payloads/Lockpick_RCM_Pro.bin
  missing /config/lockpick_rcm_pro/config.ini
sd › sys-patch: 1 outdated, 4 missing
  missing /atmosphere/contents/420000000000000B/ (4 files)
  outdated /config/sys-patch/config.ini
sd: 1125 missing, 18 outdated, 1 in place
```

`-v` lists every file, `-q` only the totals and the conflicts. With
`--content`, `diff` shows how text files differ, and for a merge, what it
writes. `sync --dry-run` writes
nothing.

To see them in your own diff tool, set `PARMENTIER_DIFF`, such as to
`nvim -d`, `delta` or `difft`. `--content` then runs it on each text file,
one after the other, with two paths: `card/NAME` and `recipe/NAME` (or
`merged/NAME`). They are read-only copies in a temporary folder, where the
tool runs, so a change made in the tool reaches neither the card nor the
recipe. The command is split on spaces.

A file whose size and time are as the last sync left them is not read again;
`--verify` reads every one. `--target` names the target the card holds; by
default, it is the one the card was synced from, or the recipe's only one.

The card's other files, those the recipe does not place and no sync
recorded, are never touched unless you ask. `diff --untracked` lists them,
grouped by folder like the rest; `sync --prune` removes them, then the
folders that leaves empty, so the card holds the recipe's tree and nothing
else. A target's `ignore` keeps what is not the recipe's business out of
both, such as what the device writes on its card itself. Its globs start at
the card's root, and match whatever the case on FAT32 and exFAT; one that
matches a folder covers everything in it, which is then not even read:

```yaml
targets:
  sd:
    profile: fat32
    ignore: [/Nintendo, /emuMMC, /.Spotlight-V100, /.fseventsd, /**/._*]
```

A folder the card refuses to show, such as macOS's `.Spotlight-V100`, stops
`--untracked` until `ignore` names it.

`parm adopt RECIPE CARD PATH...` brings such files into the recipe: it prints
a package that places them, to paste under the target's `packages`. A PATH
that names a folder adopts the untracked files under it. Text that YAML holds
exactly, UTF-8 with one kind of line end, is kept `inline`, with `newline:
crlf` when its lines end so; any other file is kept as `inline_xz`, up to 64
KiB. `--local DIR` copies the files under DIR, relative to the recipe's
folder, and places them with `path` instead, whatever their size. When they
are two or more and all their folder there holds, the package places that
folder whole (`path: files/switch/app/` and `unpack: /switch/app`):

```console
$ parm adopt switch.yml /Volumes/SWITCH /bootloader/nyx.ini
nyx-ini:
    files:
        /bootloader/nyx.ini:
            inline: |
                [config]
                themecolor=167
                ...
            newline: crlf
```

parmentier does nothing on its own to a card: no cleaning macOS's `._*` and
`.DS_Store` files unless `--prune` is asked, no clearing the archive bit. The
exception is its own: on FAT32 and exFAT, macOS writes a `._` file beside
every file and folder a program writes, to hold an extended attribute it
gives them all and lets no one remove (`com.apple.provenance`). `sync`
removes those beside what it wrote. A
folder the recipe dropped is removed only once empty.

## Progress

Each download is named by its package when it starts. On a terminal, the last
line then counts the bytes each download has received; elsewhere, a `still
receiving` line comes every 10 seconds.

## Errors

Errors name the target, the part, the package and the recipe's line, and
show that line:

```
error: /a:b: "a:b" holds ':', which FAT32 cannot store
 --> recipe.yaml:6:7
  |
6 |       p: {inline: hi, to: "/a:b"}
  |       ^^^^^^^^^^^^^^^^^^^^^^^^^^^ sd › p
```

`--no-snippet` shows the line number only, for a recipe decrypted by sops.

## Generators

A program built on `parmentier-core` can add its own target keys, such as
`apps` for Homebrew Channel apps, and get `parm`'s whole command line with
them in one line: `parmentier::main::<(Apps,)>("apps-parm", version)`. See
[docs/generators.md](docs/generators.md) and
[`examples/apps-generator`](examples/apps-generator).

## Design

[DESIGN.md](DESIGN.md) holds the design and every decision behind it.

## License

[0BSD](LICENSE).
