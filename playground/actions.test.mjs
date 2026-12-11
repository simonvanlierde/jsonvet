import assert from "node:assert/strict";
import { test } from "node:test";
import { fixesFor, fixSummary } from "./actions.mjs";
import { snippets } from "./snippets.mjs";

test("a correction finds the fixes that name its index, whatever its rule or message", () => {
  const fixes = [
    { rule: "duplicate-key", index: 1, safe: false, key: 7, problems: [7, 13] },
    { rule: "duplicate-key", index: 7, safe: false, key: 7, problems: [] },
    { rule: "syntax", index: 30, safe: true, problems: [31] },
  ];
  const p = (rule, index, message) => ({ rule, index, message, related: [] });
  assert.deepEqual(fixesFor(p("duplicate-key", 13), fixes), [fixes[0], fixes[1]]);
  assert.deepEqual(fixesFor(p("duplicate-key", 7), fixes), [fixes[0], fixes[1]]);
  // A reworded message still finds the trailing comma's fix.
  assert.deepEqual(fixesFor(p("syntax", 31, "a comma before `]` is not allowed"), fixes), [fixes[2]]);
  // A problem at a fix's own index is not that fix's problem unless the core says so.
  assert.deepEqual(fixesFor(p("syntax", 30), fixes), []);
  assert.deepEqual(fixesFor(p("syntax", 99), fixes), []);
});

test("a note on any copy of a key finds every fix of that key, and only that key", () => {
  // fix('{"a":1,"a":2,"a":3,"b":1,"b":2}', "json", true): only a key's first fix lists its copies.
  const fixes = [
    { rule: "duplicate-key", index: 1, safe: false, key: 7, problems: [7, 13] },
    { rule: "duplicate-key", index: 7, safe: false, key: 7, problems: [] },
    { rule: "duplicate-key", index: 19, safe: false, key: 25, problems: [25] },
  ];
  const p = (index) => ({ rule: "duplicate-key", index, message: "", related: [] });
  assert.deepEqual(fixesFor(p(13), fixes), [fixes[0], fixes[1]]);
  assert.deepEqual(fixesFor(p(7), fixes), [fixes[0], fixes[1]]);
  assert.deepEqual(fixesFor(p(25), fixes), [fixes[2]]);
});

test("a summary counts the fixes by kind", () => {
  const f = (rule) => ({ rule, index: 0, safe: true });
  assert.equal(fixSummary([f("syntax")]), "Fixed 1 problem: 1 trailing comma.");
  assert.equal(
    fixSummary([f("syntax"), f("syntax"), f("duplicate-key")]),
    "Fixed 3 problems: 2 trailing commas, 1 duplicate key.",
  );
});

test("a summary names mixed line endings", () => {
  const f = { rule: "mixed-line-endings", index: 4, safe: true };
  assert.equal(fixSummary([f]), "Fixed 1 problem: 1 mixed line ending.");
});

test("the snippets give a complete hook config and a check-only workflow with checkout", () => {
  const s = snippets({ version: "4.0.0", dialect: "json5", file: "config.json", text: "{}" });
  assert.match(s.hook, /^repos:\n {2}- repo: .*\n {4}rev: v4\.0\.0\n {4}hooks:\n {6}- id: jsonvet$/);
  assert.match(
    s.action,
    /steps:\n {6}- uses: actions\/checkout@[0-9a-f]{40}(?:[^\n]*\n){3} {6}- uses: simonvanlierde\/jsonvet@v4$/,
  );
  assert.doesNotMatch(s.action, /--fix|jsonvet fmt/);
  assert.equal(s.cli, "uvx jsonvet -- 'config.json'");
  assert.equal(s["cli-fix"], "uvx jsonvet --fix -- 'config.json'");
  assert.equal(s["cli-format"], "uvx jsonvet fmt -- 'config.json'");
});

test("the workflow and hook limit overrides to the filename class", () => {
  const s = snippets({ version: "4.0.0", dialect: "jsonc", file: "a.json", text: "{}" });
  assert.match(s.hook, /args: \[--dialect, 'jsonc:\*\.json'\]/);
  assert.match(s.action, /args: --dialect jsonc:\*\.json/);
  assert.equal(s["cli-fix"], "uvx jsonvet --fix --dialect jsonc -- 'a.json'");
});

test("the CLI keeps the dropped name and quotes it for the shell", () => {
  const settings = { version: "4.0.0", text: "{}" };
  const s = snippets({ ...settings, dialect: "jsonl", file: "-today's data.ndjson" });
  assert.equal(s.cli, "uvx jsonvet -- '-today'\\''s data.ndjson'");
  assert.equal(snippets({ ...settings, dialect: "jsonc", file: "data.jsonc" }).cli, "uvx jsonvet -- 'data.jsonc'");
  assert.equal(snippets({ ...settings, dialect: "jsonc", file: ".jsonc" }).cli, "uvx jsonvet -- '.jsonc'");
  assert.equal(snippets({ ...settings, dialect: "json", file: "-" }).cli, "uvx jsonvet --dialect json -- './-'");
  assert.equal(
    snippets({ ...settings, dialect: "json5", file: "data.ndjson" }).cli,
    "uvx jsonvet --dialect json5 -- 'data.ndjson'",
  );
  assert.equal(snippets({ ...settings, dialect: "jsonl", file: "data.ndjson" }).tracked, true);
  assert.equal(snippets({ ...settings, dialect: "json", file: "-" }).tracked, false);
});

test("the CLI override accounts for the JSONC modeline", () => {
  const s = snippets({
    version: "4.0.0",
    dialect: "json5",
    file: "data.json",
    text: "\uFEFF // -*- mode: jsonc -*-\n{}",
  });
  assert.equal(s.cli, "uvx jsonvet --dialect json5 -- 'data.json'");
});
