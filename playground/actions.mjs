// Pure helpers for the Fix and Format actions: the fixes a
// correction names, and the sentence that says what an action did.

// The fixes (from fix()) that remove a problem. The core names, for each fix, the `index` of
// every problem `check` reports that it removes, so no rule or message text is matched here.
export const fixesFor = (problem, fixes) => fixes.filter((f) => f.problems.includes(problem.index));

const KINDS = {
  "byte-order-mark": ["byte order mark", "byte order marks"],
  "missing-final-newline": ["missing final newline", "missing final newlines"],
  "mixed-line-endings": ["mixed line ending", "mixed line endings"],
  "duplicate-key": ["duplicate key", "duplicate keys"],
  syntax: ["trailing comma", "trailing commas"],
};

// "Fixed 3 problems: 2 trailing commas, 1 duplicate key."
export function fixSummary(fixes) {
  const counts = new Map();
  for (const f of fixes) counts.set(f.rule, (counts.get(f.rule) ?? 0) + 1);
  const parts = [...counts].map(([rule, n]) => `${n} ${KINDS[rule]?.[n === 1 ? 0 : 1] ?? rule}`);
  const n = fixes.length;
  return `Fixed ${n} ${n === 1 ? "problem" : "problems"}: ${parts.join(", ")}.`;
}
