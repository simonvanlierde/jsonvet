# 22. Recover after the first syntax error without changing the first pass

Status: accepted (2026-12-03)

## Context

jsonvet stops at the first syntax error. A file with three mistakes can take three runs to fix
([#364](https://github.com/simonvanlierde/jsonvet/issues/364)). The verdict and exit code still
need to follow the [1.4 contract](0001-one-parser-and-the-1.4-contract.md).

## Options

- **Keep stopping at the first error.** No new parser work, but users see only one mistake at a
  time.
- **Carry recovery state through the first pass.** Resuming with the original parser state is
  useful, but it changes the loop that reads every file. On 2026-12-03 the `config_file` case in
  [#369](https://github.com/simonvanlierde/jsonvet/pull/369) took 24,542 instructions on main and
  24,911 on the branch in GitHub CI, up 1.5% against a 1% limit. Local runs did not reproduce that
  difference. The cause is unknown.
- **Recover separately after a syntax error.** Leave the first pass alone and read enough of the
  failed input again to find where to resume. After the first error, report only syntax errors.
  The structure is a guess, so a misplaced brace could otherwise make keys from two different
  objects look like duplicates. Argued, not measured.

## Decision

Keep parsing and recovery separate. A clean file never enters recovery, and neither loop tries
to repair the input during the first pass. Keep the same first syntax error and span, verdict
and exit code.

For documents, the first pass records the grammar state and original token position only when
it stops on a syntax error and further diagnostics are enabled. The
continuation takes the open containers and uses the same grammar step on the original input,
with lint rules, event output and edit scanning off. There is no synthetic document to parse and
no offset mapping. The recovery rules can skip a broken token, fill a missing grammar slot, or
return to a matching open container. A repair alone does not make the next error independent.
Wait for the grammar to consume a real token before reporting again. A separator after a
virtual empty slot is not enough on its own. Dropping a trailing comma guesses nothing: the closer
it consumes is a real token, so the next error is reported.

The continuation has a 64 KiB suffix limit and separately bounds the number of repairs and
ancestor checks. If the remaining suffix does not fit, stop rather than feed the grammar a
truncated token that can cause a false end-of-file diagnostic.

Report at most 100 syntax errors per file, including the first, without a note at the cap. There
is no user option. Tests can set the internal cap to 1 to get exactly the original report. Recovery
must make progress or stop, and later syntax offsets must increase and stay on character boundaries
in the original input.

Start with JSON Lines. Resume after the next LF, with non-syntax rules off and no event sink. If
the file was checked in parts, join the original reports through the first syntax error, then
recover once across the rest of the file. The cap applies to the whole file, not each part. Keep
the default at 1 during implementation. Try one token error in another dialect before choosing
how to recover inside tokens or nested structures.

Recovery produces diagnostics only. It adds no parser events, schema findings or edits. `fmt` still
refuses malformed input, and jsonvet still skips schema validation for the whole malformed file,
including a JSON Lines file with good records. `--fix` still refuses syntax errors other than
trailing commas it knows how to fix.

## Consequences

Users can fix more than one problem in a run. A later diagnostic can still be a consequence of an
earlier mistake, so recovery can stop when it cannot find a reliable place to resume. Readers of
machine output can see more diagnostics and larger counts. Mark that change **Breaking** in the
changelog when the default cap rises to 100.

## Confirmation

- At cap 1, compare the full report with the current parser, including the first diagnostic's exact
  span. At higher caps, removing syntax errors after the first must give that same report. Check
  that verdicts and exit codes still pass the differential test against check-json5 1.4.1.
- For JSON Lines, compare split and unsplit reports at caps 1, 2 and 100. Cover LF, CRLF, a lone CR,
  blank records, Unicode offsets, and a final record without an LF. Test a file above the CLI split
  threshold and confirm recovery adds no events, schema findings or edits.
- Run `just counts` and compare clean-file wall time across link orders under
  [0004](0004-measure-before-adopting-a-speed-up.md). These are gates for the implementation, not
  results from this record.

## Revisit if

A real file hits the cap with distinct errors, later diagnostics mostly repeat one mistake, or
recovery measurably slows clean input.
