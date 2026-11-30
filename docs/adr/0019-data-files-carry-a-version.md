---
status: accepted
---

# Data files carry a version, and a file from a newer Komando is never saved over

Komando keeps its settings, Hosts and Projects, favorite folders, tabs to restore and
highlights in its data folder: `settings.toml`, `library.toml`, `favorites.toml`, `tabs.toml`
and `highlights.json`. Before 1.0 none of them said which layout it had. An older Komando
opening a file a newer one wrote dropped what it didn't know on the next save. A value it
couldn't read at all, such as a new choice in a setting, made the whole file unreadable, so it
was moved aside and the user started with nothing. Going back a version, or running two
versions on one data folder, could lose data.

Each of these files now carries a `version`, a whole number per file starting at 1. The TOML
files have `version = N` as their first line; `highlights.json` is `{"version": N, "sets": [...]}`
instead of a bare array. A file without a version is from before this change and counts as 1.

- **Same or older version:** read as before. A later version that changes the layout converts
  older files when it reads them, as `Settings::migrated` already does for renamed settings.
- **Newer version:** read as far as this version can, ignoring what it doesn't know, and left
  as it is for the rest of the run. Nothing is saved over it, and the user is told to update
  Komando. If none of it can be read, the defaults stand in, and the file still isn't touched.
  It isn't broken, so it isn't moved aside as an unreadable file is.

## When to raise a version

Raise a file's version when an older Komando would lose or misread something in it: a field
renamed or moved, a new value in an existing choice, a meaning changed. A new optional field
doesn't need it, since older versions ignore it and keep working.

## Consequences

- Komando 0.9.6 and earlier don't know about versions. They read the TOML files as before,
  ignoring `version`. They can't read the new `highlights.json` layout: they keep it aside as an
  unreadable file and start with the bundled highlights.
- The Vault (`vault.json`) and Project Files already had versions of their own and are
  unchanged. Line-based files (Command History, trusted RDP certificates, `known_hosts`) have
  no version: each line stands alone, and a line that can't be read is skipped.
