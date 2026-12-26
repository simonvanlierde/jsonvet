// What the docs build shares: the repository's address, GitHub's heading anchors, and where a link
// in the Markdown goes on the site. The Markdown in docs/ stays the only source; links between docs
// go to the pages, links to other files in the repository go to GitHub. A link to a file that does
// not exist stops the build.
import { execFileSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { posix, resolve } from "node:path";
import GithubSlugger from "github-slugger";
import { Marked, Parser } from "marked";

// Pages are bundled before they run, so this is not relative to the file: the build runs in
// scripts/docs-site, and so do the tests.
export const ROOT = resolve(process.cwd(), "../..");
export const REPO = "https://github.com/simonvanlierde/jsonvet";
export const SITE = "https://simonvanlierde.com/jsonvet/";
export const QUICK_START = `${REPO}/blob/main/README.md#quick-start`;
/** Where the docs live on the site, as the CLI and the playground link to them. */
export const DOCS = "/jsonvet/docs/";

// The one page that is not from Markdown: matrix.mjs renders it from this file.
export const MATRIX = "docs/conformance.json";

// The docs nav, in reading order, in the four groups of the sidebar and the docs home. Every
// docs/*.md needs a row, so a new page cannot go unlisted.
export const GROUPS = ["Start", "Reference", "Evidence", "Project"];
export const NAV = [
  ["docs/usage.md", "Usage", "Reference"],
  ["docs/ci.md", "CI", "Reference"],
  ["docs/schemas.md", "JSON Schema", "Reference"],
  ["docs/format.md", "Formatting", "Reference"],
  ["docs/editors.md", "Editors", "Reference"],
  ["docs/conformance.md", "Conformance report", "Evidence"],
  [MATRIX, "Conformance matrix", "Evidence"],
  ["docs/parser-disagreements.md", "Where parsers disagree", "Evidence"],
  ["docs/assurance-case.md", "Assurance case", "Evidence"],
  ["docs/accessibility.md", "Accessibility", "Evidence"],
  ["docs/design.md", "Design", "Project"],
  ["docs/architecture.md", "Architecture", "Project"],
  ["docs/decisions/README.md", "Decisions", "Project"],
  ["docs/roadmap.md", "Roadmap", "Project"],
];
/** The Start group, after the docs home: links that are not docs pages of their own, as [label,
    href], a site address without the base as Starlight's sidebar takes it. */
export const START = [
  ["Playground", "/"],
  ["Install", QUICK_START],
  ["Coming from check-json5", "/docs/usage.html#coming-from-check-json5"],
];

/** The page a doc becomes, relative to DOCS: usage.html, decisions/ for the decisions' README. */
export const pageOf = (src) =>
  src === MATRIX
    ? "matrix.html"
    : src
        .replace(/^docs\//, "")
        .replace(/(^|\/)README\.md$/, "$1")
        .replace(/\.md$/, ".html");

/** Every Markdown file of the site, from the repository root: docs/*.md and docs/decisions/*.md. */
export const sources = () => [
  ...readdirSync(resolve(ROOT, "docs"))
    .filter((f) => f.endsWith(".md"))
    .map((f) => `docs/${f}`),
  ...readdirSync(resolve(ROOT, "docs/decisions"))
    .filter((f) => f.endsWith(".md"))
    .map((f) => `docs/decisions/${f}`),
];

/** The plain text of inline tokens, as GitHub reads a heading for its anchor. */
const toText = (tokens) => {
  const parser = new Parser();
  return parser.parseInline(tokens, parser.textRenderer);
};
export const esc = (text) =>
  text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");

/** The anchors GitHub gives a Markdown file's headings. */
export function anchorsOf(file) {
  const slugs = new GithubSlugger();
  const marked = new Marked();
  return new Set(
    marked
      .lexer(readFileSync(resolve(ROOT, file), "utf8"))
      .filter((t) => t.type === "heading")
      .map((t) => slugs.slug(toText(t.tokens))),
  );
}

/** The diagnostic headings in the reference, used for direct matches in docs search. */
export function ruleIds() {
  const tokens = new Marked().lexer(readFileSync(resolve(ROOT, "docs/usage.md"), "utf8"));
  const start = tokens.findIndex(
    (token) => token.type === "heading" && token.depth === 2 && token.text === "Rules and severities",
  );
  if (start < 0) throw new Error("docs/usage.md has no Rules and severities section");
  const ids = [];
  for (const token of tokens.slice(start + 1)) {
    if (token.type !== "heading") continue;
    if (token.depth <= 2) break;
    if (token.depth === 3) ids.push(toText(token.tokens));
  }
  return ids;
}

// Submodules are not in this repository on GitHub, so their files link to their own repository at
// the commit pinned here.
export function submodules() {
  const config = existsSync(resolve(ROOT, ".gitmodules")) ? readFileSync(resolve(ROOT, ".gitmodules"), "utf8") : "";
  return [...config.matchAll(/path = (\S+)\s+url = (\S+)/g)].map(([, path, url]) => {
    const commit = execFileSync("git", ["-C", ROOT, "rev-parse", `HEAD:${path}`], { encoding: "utf8" }).trim();
    return { path, url: url.replace(/\.git$/, ""), commit };
  });
}

/** Where a link in doc `src` goes on the site: another page, GitHub, or unchanged. */
export function rewrite(href, src, pages, subs) {
  if (/^[a-z][a-z0-9+.-]*:|^\/\/|^#/i.test(href)) return href;
  const [path, hash] = href.split(/(?=#)/);
  let target = posix.normalize(posix.join(posix.dirname(src), decodeURI(path)));
  if (target.endsWith("/")) target = target.slice(0, -1);
  const full = resolve(ROOT, target);
  if (!existsSync(full))
    throw new Error(
      `${src}: the link ${href} names ${target}, which does not exist${target.startsWith("tests/") ? " (run git submodule update --init)" : ""}`,
    );
  const dir = statSync(full).isDirectory();
  if (dir && pages.has(`${target}/README.md`)) target = `${target}/README.md`;
  if (pages.has(target)) {
    return DOCS + pageOf(target) + (hash ?? "");
  }
  const sub = subs.find((s) => target.startsWith(`${s.path}/`));
  if (sub) return `${sub.url}/${dir ? "tree" : "blob"}/${sub.commit}/${target.slice(sub.path.length + 1)}${hash ?? ""}`;
  return `${REPO}/${dir ? "tree" : "blob"}/main/${target}${hash ?? ""}`;
}

/** A doc's title (its h1) and its summary (its first sentence that says something), for the
 * page's title and description. Skip review dates, decision records' status and "Supersedes"
 * lines, and paragraphs that only introduce lists. A record's first sentence is its context, the
 * problem it solves, so its summary leads with its title, which states the decision. */
export function describe(src) {
  const tokens = new Marked().lexer(readFileSync(resolve(ROOT, src), "utf8"));
  const h1 = tokens.find((t) => t.type === "heading" && t.depth === 1);
  const text = (t) => toText(t.tokens).replace(/\s+/g, " ").trim();
  const first = tokens.find(
    (t) => t.type === "paragraph" && !/^(?:Status:|Last reviewed:|Supersedes )/.test(t.text) && !text(t).endsWith(":"),
  );
  const title = toText(h1.tokens);
  const sentence = first ? text(first).split(/(?<=[.!?])\s+(?=[A-Z])/)[0] : "";
  const decision = /^docs\/decisions\/\d/.test(src) ? `${title.replace(/^\d+\.\s*/, "")}. ` : "";
  return { title, summary: `${decision}${sentence}`.trim() };
}

/** A fragment of the header or footer that the playground's page and the docs pages share. */
export const chrome = (name) => readFileSync(resolve(ROOT, "playground", name), "utf8").trim();
