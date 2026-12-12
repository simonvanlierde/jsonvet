---
name: jsonvet playground
description: The text you paste, set as a printer's galley proof and corrected by jsonvet in the browser.
colors:
  paper: "#fbfaf5"
  ink: "#1a1916"
  faint: "#6b675e"
  dim: "#77736a"
  pen: "#c0251b"
  rule: "#dcd8cc"
  rule-strong: "#b7b2a4"
  grid: "#f0ede4"
  tint: "#f2efe5"
  active: "#f5e6d6"
  select: "#f1d6c6"
  dark-paper: "#1b1915"
  dark-lamp: "#27231b"
  dark-ink: "#ebe5d6"
  dark-faint: "#a8a191"
  dark-dim: "#8b8475"
  dark-pen: "#ff8a73"
  dark-rule: "#3a362d"
  dark-rule-strong: "#575146"
  dark-grid: "#221f1a"
  dark-tint: "#26231d"
  dark-active: "#3a2a22"
  dark-select: "#5a3427"
typography:
  h1:
    fontFamily: "Charter, Bitstream Charter, Sitka Text, Cambria, Iowan Old Style, Georgia, serif"
    fontSize: "1.75rem"
    fontWeight: 400
    lineHeight: 1.25
  h2:
    fontFamily: "Charter, Bitstream Charter, Sitka Text, Cambria, Iowan Old Style, Georgia, serif"
    fontSize: "1.25rem"
    fontWeight: 600
    lineHeight: 1.25
  prose:
    fontFamily: "Charter, Bitstream Charter, Sitka Text, Cambria, Iowan Old Style, Georgia, serif"
    fontSize: "1rem"
    lineHeight: 1.5
  verdict:
    fontFamily: "Charter, Bitstream Charter, Sitka Text, Cambria, Iowan Old Style, Georgia, serif"
    fontSize: "1.125rem"
    fontWeight: 400
  note:
    fontFamily: "Charter, Bitstream Charter, Sitka Text, Cambria, Iowan Old Style, Georgia, serif"
    fontSize: "16px"
    fontStyle: "italic"
    lineHeight: "22px"
  aside:
    fontFamily: "Charter, Bitstream Charter, Sitka Text, Cambria, Iowan Old Style, Georgia, serif"
    fontSize: "1rem"
    fontStyle: "italic"
  text:
    fontFamily: "ui-monospace, Cascadia Code, Source Code Pro, Menlo, Consolas, Liberation Mono, monospace"
    fontSize: "15px"
    lineHeight: "22px"
  text-narrow:
    fontFamily: "ui-monospace, Cascadia Code, Source Code Pro, Menlo, Consolas, Liberation Mono, monospace"
    fontSize: "16px"
    lineHeight: "22px"
  slug:
    fontFamily: "ui-monospace, Cascadia Code, Source Code Pro, Menlo, Consolas, Liberation Mono, monospace"
    fontSize: "13px"
    lineHeight: 1.6
  data:
    fontFamily: "ui-monospace, Cascadia Code, Source Code Pro, Menlo, Consolas, Liberation Mono, monospace"
    fontSize: "12.5px"
    lineHeight: 1.5
rounded:
  none: "0"
spacing:
  xs: "4px"
  sm: "6px"
  md: "10px"
  lg: "18px"
  xl: "28px"
components:
  slug:
    textColor: "{colors.faint}"
    typography: "{typography.slug}"
    padding: "20px 0 9px"
  stage:
    textColor: "{colors.faint}"
    padding: "6px 14px 7px 12px"
    height: "48px"
  stage-selected:
    backgroundColor: "{colors.tint}"
    textColor: "{colors.ink}"
  proof-text:
    backgroundColor: "{colors.paper}"
    textColor: "{colors.ink}"
    typography: "{typography.text}"
  margin-note:
    backgroundColor: "{colors.paper}"
    textColor: "{colors.pen}"
    typography: "{typography.note}"
  snippet:
    backgroundColor: "{colors.tint}"
    textColor: "{colors.ink}"
    padding: "10px 12px"
---

## Design System: jsonvet playground

Product context is in [PRODUCT.md](PRODUCT.md). The tokens above are the light theme; the
`dark-` entries replace their light namesakes under `prefers-color-scheme: dark` (or
`data-theme="dark"`), in [style.css](style.css), which is the source of truth. A sun or moon in
the header sets `data-theme` and [theme.js](theme.js) keeps the choice; with none kept, the
system's setting holds.

### Overview

The page is a printer's galley proof with a touch of engineering drawing. The text is set with
line numbers on warm paper; every problem gets a proofreader's mark at the exact token, and the
correction is written in the margin in italic red, joined to its line by a thin leader line with a
small arrowhead. The only drawing touches are those leader lines and a very faint grid in the
margin column. Nothing else decorates the page: no title block, no boxes, no shadows.

The register is Persuade with a working checker: the first screen shows what jsonvet says about a
real config, how long it took in the visitor's browser, and how to start.

### Colors

Warm paper, near-black ink, and one proofreader's red. Nothing else is coloured.

- **Paper**: the whole page. **Ink**: text and the selected stage's bar.
- **Faint** (5.4:1 on paper): the caption, hints, notes under the verdict, meta lines.
  **Dim**: line numbers and the middle dots between slug parts.
- **Pen** (6:1 on paper): proofreader's marks, margin notes, leader lines, the
  timings, the correction count and the numbers in the gutter. Never a fill, never decoration.
- **Rule** and **rule-strong:** hairlines between parts, link underlines. **Grid:** the margin's
  20px drafting grid, barely there. **Tint:** the selected stage and the snippet ground.
  **Active:** the rows a hovered or focused correction names.
- **Dark, under a desk lamp:** the same roles on warm dark paper, with a soft pool of
  light at the top of the page. Every pair keeps AA.
- **Forced colours:** pen becomes `Highlight`, ink `CanvasText`, rules `GrayText`.

#### Named Rules

**The One-Pen Rule.** Red marks a correction and only that: the mark, its note, its leader, its
count. Severity is told by the word ("warning") and the stages' shapes, not by a second colour.

**The Light-Drawing Rule.** The drawing world stops at the leader lines and the margin grid. No
title block, dimension lines, crop marks or heavier strokes.

### Typography

System fonts only (the CSP allows only the page's own files). A serif stack for prose and the
corrections, a mono stack for the text and every string the CLI prints. The playground and the
docs pages share one scale.

- **H1** (serif 1.75rem, regular): the page's one title, on both surfaces. **H2** (serif
  1.25rem, semibold, a hairline above it on the docs pages); h3 1.0625rem, h4 1rem italic.

- **Prose** (serif 1rem): the verdict, "Use this check", tabs, and the stages' names.
- **Note** (italic serif 16px / 22px): margin corrections. Its line height equals the text's, so a
  note's first line sits on its row.
- **Aside** (italic serif 1rem): the dialect hint, the syntax-stop note, the keyboard hint,
  the CI note.
- **Text** (mono 15px / 22px; 16px / 22px under 560px so iOS does not zoom): the editor, gutter
  and mark layer share it exactly, or the marks drift off their characters.
- **Slug** (mono 13px): the job line and the colophon. **Data** (mono 12.5px): stage verdicts,
  note meta lines, list numbers.

Timings, positions and counts use tabular figures.

### Layout

- A centred column up to 1240px, side padding `clamp(16px, 4vw, 48px)`.
- Under the header bar's dashed rule come the h1, the lede (what jsonvet is, where it runs, and
  "Install it") and the check-json5 line. At 400px the lede takes two lines.
- The stages are one bordered row, each stage at least 7.5rem wide; three by two under 800px.
- From 860px the proof is two columns: the text, 80 characters of the editor's font wide (`80ch` plus the gutter and padding, so it follows the font) and a margin of at least 18.5rem on the faint grid. The
  editor grows with the text (at least 8 rows, at most 70% of the window, then it scrolls inside)
  and with the notes, which keep their row or stack below the one above.
- Past 30 corrections, when the stacked notes would run past the text, above 5,000 rows, or under
  860px, the margin gives way to a numbered list under the proof, keyed to red numbers in the
  gutter.
- Below 860px the verdict and timing come before the editor controls. On a wide screen the verdict
  follows the proof. The asides, "Use this check" fold and colophon follow in one column.

### Elevation & Depth

Flat paper. No shadows, no rounded corners. Parts are told apart by hairlines, the dashed header
rule and the margin's grid. The only inset strokes are the selected stage's and tab's 2px ink bar.

### Components

#### Caption and timing

The page opens with the h1, the lede and the check-json5 line; the file meta comes after the
controls it belongs to. Above the editor, at the right of the Fix and Format row, a caption in
small mono: the text's name, `staging.json` for the sample, a dropped file's name, `hosts.json`
with a note that it was made in the page, "Shared text" or "Your text" (which the sample becomes
at the first edit); its line count; and "Copy share link", an underlined text button, with
"(includes your text)" beside it. The caption is not a live region, so typing does not
announce it. The sample controls sit under the keys line. When a sample replaces a draft,
"Restore previous text" brings back the text, selected dialect and caret.

The verdict row gives the time for the WebAssembly check and result decoding. Its link leads to
the CLI benchmarks. Fix and Format show their own times alongside it. The version is in the
footer line with the name.

#### Proof stages

A radio group of six buttons (`role="radio"`), one tab stop, arrow keys and Home/End to move and
choose. Each shows its name and, in red mono, its error and warning counts with a square or a
triangle; a tick when clean; "not checked" for a long text. The
selected stage has the tint and a 2px ink bar at its foot. Each shows its counts in words ("1 error", "2 warnings", "✓ no problems") and, below them, "first at 2:3" or "first syntax at 2:3". One italic hint under the row, one sentence of about 100 characters, says what the
dialect adds, names a common file that is one where there is one (`package.json`, `tsconfig.json`) and says which files the CLI checks in it.

#### Actions

A row of small mono controls between the stages and the proof, set like the slug: two split
buttons, **Fix** (with its count of fixes, "Fix 2") and **Format**. The main part runs the action
with the current settings. The small part beside it, a caret with a dot and a count when any
setting differs from its default, opens a popover under the button (a bottom sheet under 560px).
Both parts are outlined controls: a 1px ink border, no fill, the tint on hover and while open.

The popover is a native `popover`, set in the same mono. A heading, then one row per setting that
applies to the dialect: a faint label and a compact control, between dashed rules. A choice (indent:
2, 4, tab) and an on/off setting (bracket spacing, drop duplicate keys, normalize JSON5, fill number arrays, JSON5 only)
are segmented controls with `role="radiogroup"`, one tab stop each and arrow keys inside; the
chosen part has the tint and a 2px ink bar at its foot, like a stage. A number (width) is a small
field. The foot shows the same settings as real config on the tint, with a copy icon in its corner: a `[format]` table
for `jsonvet.toml`, or the `jsonvet --fix` flags. At the defaults it says there is nothing to set.
Esc closes it and returns focus to the button. The settings come from one table in
`settings.mjs`, so a new setting is a new row.

Fix stays focusable at zero and says why when used. The result is an italic aside under the proof
("Fixed 2 problems: ... Ctrl+Z undoes it.", "Already formatted.", or the syntax error that stopped
Format), and the timing beside the verdict gains "fixed in 0.2 ms" or "formatted in 1.1 ms". The two groups wrap.

#### Proof

A textarea over two layers that never take input: the gutter (a fixed slot for a correction's
number, then the line number, so the text never moves) and the mark layer (transparent text).
Focus draws a 2px ink rule down the proof's left edge. A dragged file gets a dashed ink outline.

#### Proofreader's marks

The signature. A caret `‸` under the line where the problem starts. A problem from any rule but
`syntax` has its token struck through (dele). A syntax error has its token underlined.
The place a problem names (a duplicate key's first copy, the bracket an
unclosed value opened at) is ringed. A byte order mark, which has no width, gets a 3px bar. The
token is a quoted string, a run of word characters, or one character (`tokenEnd` in `proof.mjs`).

#### Margin notes

Each correction is a list item: a button with the CLI's message in italic red (JSONPaths in mono,
a one-character code span such as `,` on the tint so it does not read as the sentence's comma)
whose accessible name starts with the message and includes its position, severity and related place,
and a mono meta line
with the position, "warning" when it is one, the rule id linked to its section in docs/usage.md,
"first at 6:5" and, for a correction with a fix, an underlined "apply" in ink (not pen: the pen
marks the correction, not the cure). A fix that is not safe reads "changes data: allow in Fix options" until the
"drop duplicate keys" option is on. A byte order mark's note adds a line on why only some dialects flag it. A related place gets its own short note ("key first set here 6:5"), hidden from screen
readers. A thin red leader runs from the end of the row to the note, with an arrowhead at the
text; a stacked note's leader bends at the margin's edge. Hovering or focusing a correction tints
its rows and darkens its leader. In the list form, each note shows the same number as the
gutter.

#### Verdict

The verdict distinguishes syntax errors from text that parses but breaks a rule, and links to
project settings below. On narrow screens the first problem appears beside the verdict as a
button that moves the caret to the problem. A hidden live region repeats the verdict a second
after the last change. An empty text gets no marks or notes, and the verdict "Paste or drop a file
to check it." in ink; each stage says "empty" in ink, with no mark or count. Before the checker loads, hidden placeholder
text holds the room of the stage verdicts, hint, first problem, scope line and timing, so the page
does not move when they arrive. Italic asides explain why the check reports only syntax after the first
syntax error, a byte order mark that the dialect does not flag, and why the marks
are off for a big text. The paste-and-F8 line sits above the proof. Under the heading, the lede
says in one line what jsonvet is and where it runs, with "Install it" linking to the README's Quick
start; the line after it says the page is the successor of check-json5, with a link that opens the hook.

#### Use this check

The fold's title is "Use this check in your project".

A `details` fold, open by default from 860px and closed below, with a tab list (pre-commit or prek hook, GitHub Action,
command line), arrow keys between tabs. Each panel holds a focusable, scrolling `pre` on the tint
and a copy icon in its corner, as in the options popovers. The hook and workflow panels provide
complete files for the check. Formatting is separate. The command-line panel gives the check,
safe fixes and formatting for the dropped file or sample, with a dialect override when the
filename or modeline would choose another dialect.

#### Colophon

One short italic sentence on the playground only: the text is checked in the browser and never
sent. It is not in `footer.html`, which the docs pages share. Then the shared mono line: "jsonvet
<version> · Simon van Lierde · MIT or Apache-2.0 · source · accessibility", the version added by
the playground's script. A note beside "Copy share link" says the link includes your text.

#### Docs pages

`docs/*.md` and the decision records, built by Starlight (`scripts/docs-site`, ADR 0019) into the
site's `docs/` pages, with the tokens of this stylesheet mapped onto Starlight's variables in
`src/styles/jsonvet.css`: Charter for the prose, the mono for the sidebar and code, warm paper, ink
for the page in view (the stage's ink bar on its left in the sidebar) and the pen for focus only.
The header is the playground's own bar (`header.html`, `chrome.css`): the site name; the docs,
install (the README's Quick start) and GitHub links; the search and the theme choice. On a narrow
phone the docs' bar, which also holds the search and menu buttons, drops GitHub from 400px and
install from 360px; the footer and the menu have them. The sidebar lists the pages in four groups,
Start, Reference, Evidence and Project, as the docs home does (`NAV` in `scripts/docs-site/lib.mjs`),
and the right column lists the page's sections; group names, sidebar and contents are in the slug style.
Starlight's own controls are set as the Fix and Format buttons: the search button (with its
shortcut in faint mono, not on a key cap), the menu button and the "On this page" toggle are square,
with a 1px ink border, no fill, and the tint on hover and while open. The search dialog is square
and has no blur behind it. Previous and next are a hairline-topped row: a faint mono label over the
page's name in the serif. No shadow anywhere. The text is prose in the serif; code and tables sit on the
tint or between hairlines, and code blocks and wide tables scroll inside their own focusable, named
boxes. No syntax colours: the One-Pen Rule holds here too. A skip link comes first, and the footer
is the playground's colophon line (`footer.html`), the same markup on both. Without script the system's theme holds and the sidebar opens from the menu
button.

#### Matrix page

`docs/matrix.html`, built by `scripts/docs-site/matrix.mjs` from `docs/conformance.json`, which
`conformance/report.py` writes next to `docs/conformance.md`. The dialect and filter work without script.
They are radio inputs set as segmented controls (the tint and the 2px ink bar), read by `:has()` in
`scripts/docs-site/src/styles/matrix.css`; a browser without `:has()` shows every table unfiltered. The filter's legend gives the
counts and disables an empty choice. Rows are the files, grouped by folder under a faint mono
heading, with the name in a sticky first column; the columns are the dialect's parser runs, their
names turned upright. Cells are text marks (✓ ✗ ‼ A R) in ink, with the parser and verdict in words
for screen readers and in a tooltip. Rows with a disagreement, crash or timeout are bold. No red: the
pen marks corrections, and nothing here is one. A file name or a parser name links to `#file/<path>`
or `#parser/<name>`, a section shown by `:target`: the file's text (invisible characters named in
small boxed mono, the first 2,000 characters), its expected verdict and source per dialect, every
run's verdict, the note on it, and a link that opens it in the playground. The legend below the
dialect picker opens on request, with one boxed glyph per meaning. The page scrolls vertically and
the table scrolls horizontally within its own region when it is wider than the viewport. From
1100px the details stay alongside the table as the page moves. Below that they follow the table.
With script, a table that fits keeps its header in view, and the Back link restores focus to the
file or parser that opened the details.

### Do's and Don'ts

- Do keep the editor, gutter and mark layer on one font size and line height.
- Do keep every string the CLI prints in mono, and prose in the serif.
- Do show measured timings only, and a bound ("under 0.1 ms") below the clock's step.
- Do build message text as DOM nodes; never pass it through `innerHTML`.
- Don't add inline style or script, external fonts or any other host: the CSP refuses them, and
  `smoke.mjs` checks it. Positions set from script go through the CSSOM.
- Don't add a second accent, a title block beyond the h1 and its two lines above the dialects, boxes round the proof, rounded corners or shadows.
- Don't use the pen for anything that is not a correction.
