// Pure helpers for the Fix and Format actions: the fixes a
// correction names, and the sentence that says what an action did.

// The fixes (from fix()) that remove a problem. The core names, for each fix, the `index` of
// every problem it targets, so no rule or message text is matched here. The fixes of one
// duplicate key share a `key` and only the first lists the copies, so a match takes in every
// fix with its key.
export function fixesFor(problem, fixes) {
  const own = fixes.filter((f) => f.problems.includes(problem.index));
  const keys = new Set(own.map((f) => f.key).filter((k) => k !== undefined));
  return keys.size ? fixes.filter((f) => own.includes(f) || keys.has(f.key)) : own;
}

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
