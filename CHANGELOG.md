# Changelog

All notable changes to this project are documented in this file.

## [v0.3.0] - 2026-12-29

- **Feat:** `PARMENTIER_DIFF` names your own diff tool, such as `nvim -d` or `delta`, for `parm diff --content`
- **Feat:** `url` accepts plain `http://`, for servers that offer nothing else; its `sha256` is still required
- **Breaking:** for the library, a `url` source holds a `DownloadUrl` instead of an `HttpsUrl`; recipes are unchanged

## [v0.2.0] - 2026-12-27

- **Feat:** `path` ending in `/` names a local folder, placed as an archive is: every file it holds, each compared and synced on its own
- **Feat:** `parm adopt --local` places the copied files as one folder when they are all it holds
- **Breaking:** for the library, `plan::JobKey` has a `Folder` variant; recipes are unchanged

## [v0.1.0] - 2026-12-26

The first release.

- **Feat:** `parm build`: a recipe's targets, each a folder, built from hash-pinned sources and published in one atomic rename
- **Feat:** sources: local files, HTTPS URLs, inline text and bytes, GitHub release assets, files and trees of a commit, Google Drive files
- **Feat:** placements: a file `to` a path, `unpack`, `extract` by globs, one `folder` of an archive; zip, RAR and 7z, with zip-slip, links, encryption and sizes checked
- **Feat:** profiles `fat32`, `exfat` and `posix`: their path rules and size limits, checked before anything is written
- **Feat:** packages split into `parts`, collision policies, and `x-` keys of your own
- **Feat:** Luau hooks, `transform`, `post` and `check`, in a sandbox that reaches the tree only
- **Feat:** `parmentier.lock`: floating tags and globs resolved once, `parm lock`, `parm update`, `build --locked`
- **Feat:** `parm diff` and `parm sync`: a card compared three ways with what the last sync placed, the card's own changes kept, text files changed on both sides merged
- **Feat:** `diff --untracked`, `sync --prune` and a target's `ignore`, for the files a card holds that the recipe does not place
- **Feat:** `parm adopt`: a package for a card's files, ready to paste
- **Feat:** `parm check`, `parm schema` and a JSON Schema for editors
- **Feat:** the command line as a library, with Generators: keys of a host program's own, such as wiiform's
- **Feat:** Linux, macOS and Windows
