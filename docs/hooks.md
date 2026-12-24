# Writing hooks

A hook is a small [Luau](https://luau.org) script that changes what a package
places, or checks the finished tree. Most recipes need none: placements
(`to`, `unpack`, `extract`, `folder`) and `files` cover most cards. Reach for
a hook when a file must be edited, or a rule checked, and no key does it.

A hook sees the tree being built, and nothing else: not your disk, not the
network, not the clock. The same recipe gives the same tree on every machine.

## Where hooks go

There are three kinds:

| Key         | Goes on                           | Runs                                         | Gets                     | Gives                        |
| ----------- | --------------------------------- | -------------------------------------------- | ------------------------ | ---------------------------- |
| `transform` | a source: a package or a `files` entry | after the source is fetched and checked | the file, or the archive's names | the new file, or the names to keep |
| `post`      | a package                         | once every package is placed, in package order | `tree`, to read and change | nothing                      |
| `check`     | a package                         | after every `post`, in package order          | `tree`, to read only     | nothing, or an error         |

A package has at most one `post` and one `check`, and each source at most
one `transform`. A hook is written in the recipe, or kept in a file beside
it:

```yaml
packages:
  hekate:
    github: { repo: CTCaer/hekate, tag: v6.5.1, asset: hekate_ctcaer_*.zip }
    unpack: /
    post: |
      tree:remove("/hekate_ctcaer_6.5.1.bin")
  sys-patch:
    github: { repo: impeeza/sys-patch, tag: v1.5.6, asset: sys-patch.zip }
    unpack: /
    check: { path: hooks/sys-patch.luau }
```

A script file's path is from the recipe's folder. It is read when the recipe
is, so `parm check` finds a missing one.

## `transform`: change a file before it is placed

On a file placed with `to`, a `transform` gets the file's bytes as `...`,
and returns the new bytes as a string:

```yaml
files:
  /bootloader/hekate_ipl.ini:
    path: hekate_ipl.ini
    transform: return (...):gsub("autoboot=0", "autoboot=1")
```

On an archive placed with `unpack`, `extract` or `folder`, it gets the
archive's names instead, as a list: files as `dir/file`, folders as `dir/`.
It returns the names to keep. Returning a name the archive does not hold is an
error.

```yaml
unpack: /
transform: |
  local keep = {}
  for _, name in ipairs(...) do
    if not name:match("%.txt$") then
      table.insert(keep, name)
    end
  end
  return keep
```

The result of a file's `transform` is kept in the cache, so the next build
does not run it again for the same file.

## `post`: change the placed tree

A `post` hook gets `tree`, and may read, write, copy, remove and rename
files. It runs once every package is placed, so it can see and edit other
packages' files too.

```yaml
post: |
  local config = ini.decode(tree:read("/config/sys-patch/config.ini"))
  config.options.patch_sysmmc = "0"
  tree:write("/config/sys-patch/config.ini", ini.encode(config))
```

What a hook writes belongs to its package: `diff` and `sync` list the file
under it. Writing over another package's file goes through the target's
`collisions` policy, as if the package placed it.

## `check`: stop a build that went wrong

A `check` hook reads the final tree, after every `post`. It cannot change
it. `error` stops the build, naming the package and the message:

```yaml
check: |
  if #tree:glob("/switch/*.nro") == 0 then
    error("no homebrew in /switch", 0)
  end
```

The `0` leaves the script's line out of the message. Without it, the message
names the line, which helps while writing the hook.

## `tree`

Paths start at the tree's root: `/switch/a.nro`. A path that would leave the
tree, such as one holding `..`, is an error. `/etc/passwd` is a path of the
tree, never of your disk.

| Call                  | Does                                                                                     |
| --------------------- | ---------------------------------------------------------------------------------------- |
| `tree:read(p)`        | The file's bytes, as a string.                                                           |
| `tree:write(p, s)`    | Writes the string `s` as the file `p`, made if missing. It keeps the mode of the file it replaces. |
| `tree:copy(a, b)`     | Copies the file `a` to `b`, mode included. A large file is copied without passing through the script. |
| `tree:remove(p)`      | Removes a file, or a folder and all it holds.                                            |
| `tree:rename(a, b)`   | Moves a file or a folder. `b` is the new path, not the folder to move into.              |
| `tree:exists(p)`      | Whether a file or a folder is at `p`.                                                    |
| `tree:glob(pattern)`  | The files' paths the pattern matches, sorted. `*` stays in a folder, `**` crosses them. On FAT32 and exFAT, case is ignored. |
| `tree:size(p)`        | The file's size, in bytes.                                                               |
| `tree:mode(p)`        | The file's permission bits.                                                              |
| `tree:mode(p, m)`     | Sets them, at most `0o777`. Luau has no octal numbers: write `tonumber("755", 8)`, or `493`. FAT32 and exFAT keep no modes. |
| `tree:owner(p)`       | The name of the package that placed the file or the folder.                              |

In a `check` hook, `write`, `copy`, `remove`, `rename` and `mode(p, m)` are
errors.

## Formats

Each has `encode` and `decode`. Encoders sort keys, so the same table always
gives the same text.

- **`json`**: `json.encode` writes two-space indents and a final newline.
- **`yaml`**: decodes as the recipe is read, with the same limits.
- **`ini`**: sections, `key=value` lines, and whole-line `;` and `#`
  comments. Anything else, a section twice, or a key twice in one section, is
  an error. Keys before the first section are in the section `""`. A decoded
  file is encoded back in its own order, with new keys after, sorted.
  Comments are not kept.

```lua
local config = ini.decode(tree:read("/bootloader/hekate_ipl.ini"))
config.config.autoboot = "1"
tree:write("/bootloader/hekate_ipl.ini", ini.encode(config))
```

Every value an INI file holds is a string: write `"1"`, not `1`.

## Other functions

- **`log.info(...)`** and **`log.warn(...)`** print a message, labelled with
  the package: `sd › sphaira: …`. A warning starts with `note:`. `print` is
  `log.info`.
- **`sha256(s)`** gives the SHA-256 of a string, as 64 lower-case hex digits.
- Luau's `string`, `table`, `math`, `utf8`, `buffer` and `bit32` libraries.

Nothing else exists: no `os`, `io`, `require`, `load`, `debug` or
`coroutine`. `math.random` works, seeded from the recipe and the hook, so it
gives the same numbers on every build of the same recipe.

One thing still differs between runs: `tostring` of a table or a function
shows its address. Do not write it to a file.

## Limits

A hook that uses more than 256 MiB of memory, or runs about a second of
work, stops the build:

```
error: post hook used more than 256 MiB
error: post hook ran too long: it may loop forever
```

A recipe can change both, for all its hooks, under its top-level `limits`:

```yaml
limits:
  hook_memory: 512 MiB
  hook_ticks: 200000000
```

A tick is counted at each function call and each turn of a loop. Editing a
200,000-line text file takes about 1.4 million.

## Errors

An error names the hook, its script file if it has one, and the script's
line. Under it, the recipe's line shows the package:

```
error: check hook hooks/check.luau, line 2: boom
 --> r.yml:9:7
  |
9 |       pack:
  |       ^^^^^ sd › pack
```

`line 2` is the script's, `r.yml:9` the package's in the recipe.
