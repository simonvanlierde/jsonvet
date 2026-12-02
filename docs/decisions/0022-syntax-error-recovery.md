# 22. The parser recovers after a syntax error and reports up to 100 per file

Status: accepted (2026-12-02)

## Context

jsonvet stops at the first syntax error in a file, so a file with three mistakes takes three
runs to fix. Biome recovers and reports them all, and a tool that moved from Biome to a parser
that stops at the first error lost exactly that second finding (#364).

Two contracts limit what recovery may change. Verdicts and exit codes stay equal to check-json5
1.4 ([0001](0001-one-parser-and-the-1.4-contract.md)). And a file with a syntax error is not
fixed, formatted or checked against a schema, because its structure is not known.

## Options

- **Stop at the first error**, as now. One run per mistake.
- **Recover, and report every rule past the first error.** Past a syntax error the structure is
  a guess: a skipped `}` puts the next object's keys in the one before, and those then show as
  duplicate keys that are not in the file. Argued, not measured.
- **Recover, and report only syntax errors past the first.** The guessed structure decides
  where the parser goes on, but nothing that depends on it is reported.
- **No cap**, or a cap that depends on time. A file of many mistakes, such as a binary file
  checked by mistake, would print a line for each, and a time budget gives a different report on
  a busy machine ([0010](0010-schema-limits-are-deterministic-caps.md)).

## Decision

Recover, and report only syntax errors past the first, at most 100 per file, the same cap as
schema errors. The cap is a hidden `Config` field for tests, not an option. Past the cap the
parser stops without a note.

Recovery starts only after the first syntax error, so a file has a syntax error exactly when it
had one before, and verdicts and exit codes do not change. `scripts/differential.py` asks only
whether a file has any syntax error, and compares duplicate keys only for files without one, so
the 1.4 contract holds as it is.

`--fix`, `jsonvet fmt` and `--schema` still refuse a file with a syntax error; `--fix` still
mends a file whose only syntax errors are trailing commas. A good JSON Lines
record next to a bad one still gets no schema check.

The recovery code is cold and kept out of the path a clean file takes. It ships as a minor
release, with a **Breaking** line in the changelog: a file with several syntax errors gets
more lines in every output format.

## Consequences

- One run shows every syntax error up to the cap, with no false duplicate-key, number or code
  point findings after the first.
- A file with a syntax error can show a problem that recovery invented, such as a missing `,`
  where a skipped token left the parser. Each recovery moves forward by at least one character
  and stays quiet until a token reads cleanly, so the errors' offsets strictly increase.
- Text after the first error is read again where recovery needs it. The cap bounds that too.
- Scripts that read only the first syntax error of a file still get it first.

## Confirmation

The parser tests that the report with the cap at 1 equals the report before recovery. The fuzz
targets and property tests, through a hidden setter for the cap, check that, with the default cap, dropping every syntax error after the
first gives the cap-1 report, and that syntax error offsets strictly increase. The differential
test in the `scaling` CI job checks verdicts against 1.4, and the `bench` job fails on +1%
instructions on clean files ([0004](0004-measure-before-adopting-a-speed-up.md)).

## Revisit if

Users ask for problems past the first syntax error other than syntax errors, a real file hits
the cap with errors that are not cascades of one mistake, or recovery measurably slows clean
files.
