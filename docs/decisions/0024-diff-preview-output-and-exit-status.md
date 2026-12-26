# 24. `--diff` prints unified diffs of the write path, and exits 1 when a file would change

Status: accepted (2026-12-11)

## Context

`--fix` and `jsonvet fmt` rewrite files, and `fmt --check` names the files it would change, but
nothing shows what a write would do before it happens. A preview is only worth trusting if it
shows the edits the write makes, byte for byte, and if a script can tell "nothing to do" from
"something would change" from "this file could not be looked at".

## Options

- **A preview flag on each command that prints the changed text.** Simple, but a whole file per
  change is hard to read, and nothing applies it.
- **A unified diff, computed by a second pass over the fixes.** Readable and appliable, but a
  second path can drift from the one that writes.
- **A unified diff taken where the write happens.** `fix_chunk` and `format::one` hold the text
  they would pass to `write_atomically`; diff that against what was read, in place of the write.

Argued, not measured. Ruff's `check --diff` and `format --diff` work the same way.

## Decision

The third option, with the diff from the `similar` crate's Myers search, which insta already
brought into the lock file.

- `jsonvet --diff` implies `--fix` and honours `--unsafe-fixes`; `jsonvet fmt --diff` implies
  `--check`, and `--check --diff` means the same.
- Standard output carries only the diffs: `--- name` and `+++ name` with no `a/` or `b/`, each
  name followed by a tab as `diff -u` writes it so a name with a space survives, so `patch -p0`
  applies them, three lines of context, and `\ No newline at end of file` where it
  applies. A file that would not change prints nothing. Lines keep their own endings, since
  `patch` needs the bytes; only `\n` ends a line.
- Standard error carries the files that cannot be read (and under `fmt`, the syntax errors and
  refusals), one count such as `would fix 3 problems in 2 files`, and a note naming each file
  where the diff removes a byte order mark or changes only line endings, which a reader cannot
  see. The problems a fix leaves are not reported: a plain check does that.
- Exit status: 0 when no file would change, 1 when a file would change or could not be read or
  formatted, 2 for a usage error. `--diff` with `--format` other than text, with
  `--max-warnings`, or with `--inspect` is a usage error.
- Myers' search takes time in proportion to the lines times the lines added or removed. When
  that would pass 2^28 in the part that differs, as for a formatted minified file or sorted keys,
  the diff replaces that part whole. A first pass counts the edits and stops at the cap, so this
  is a deterministic cap, not a timeout ([0010](0010-schema-limits-are-deterministic-caps.md)).
  Measured on a debug build: formatting a 890 kB one-line file took 67 s before the cap and 3.4 s
  with it, including the formatting itself.

## Consequences

`similar` becomes a normal dependency; the lock file gains no crate. A preview reads and fixes
every file as `--fix` does but checks none, so it reports nothing about schemas and fetches
nothing. A diff past the cap is correct but larger than it could be.

## Confirmation

`diff_applies_to_the_bytes_fix_writes` and `fmt_diff_applies_to_the_bytes_fmt_writes` in
`crates/jsonvet-cli/tests/it/fix.rs` and `tests/it/fmt.rs`, which apply each diff to a copy and
compare it with what the write path wrote, and the unit tests in `diff.rs`.

## Revisit if

A reader needs another diff format (such as JSON edits for tools), or a real file hits the cap
often enough that a smaller diff matters.
