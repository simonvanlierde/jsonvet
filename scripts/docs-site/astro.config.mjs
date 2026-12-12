// The docs site: docs/*.md as Starlight pages under /jsonvet/docs/, built into ../../site next to
// the playground's own files, which are copied in (publicDir) less its tests, tools and notes
// (csp-hash.mjs prunes them). `build.format: "file"` keeps the published addresses:
// docs/usage.html, not docs/usage/.

import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { satteri } from "@astrojs/markdown-satteri";
import starlight from "@astrojs/starlight";
import { defineConfig } from "astro/config";
import cspHash from "./csp-hash.mjs";
import { GROUPS, NAV, pageOf, REPO, SITE, START } from "./lib.mjs";
import { docBoxes, docLinks } from "./markdown.mjs";

const playground = resolve(import.meta.dirname, "../../playground");
// The social card is the playground's: the same image, alt text and cache-busting hash.
const card = readFileSync(resolve(playground, "og.png"));
const alt = readFileSync(resolve(playground, "index.html"), "utf8")
  .match(/og:image:alt" content="([^"]*)"/)[1]
  .replaceAll("&quot;", '"')
  .replaceAll("&#39;", "'")
  .replaceAll("&lt;", "<")
  .replaceAll("&gt;", ">")
  .replaceAll("&amp;", "&"); // last, so an escaped entity is not decoded twice
const cardUrl = `${SITE}og.png?v=${createHash("sha256").update(card).digest("hex").slice(0, 8)}`;
const meta = (attrs) => ({ tag: "meta", attrs });

export default defineConfig({
  site: "https://simonvanlierde.com",
  base: "/jsonvet",
  outDir: process.env.DOCS_OUT ?? "../../site", // DOCS_OUT: the tests build elsewhere
  publicDir: "../../playground",
  build: { format: "file", inlineStylesheets: "never" },
  markdown: {
    // No highlighting: the docs' code is mostly command lines and output, and each token would
    // get an inline style.
    syntaxHighlight: false,
    processor: satteri({ mdastPlugins: [docLinks], hastPlugins: [docBoxes] }),
  },
  integrations: [
    starlight({
      title: "jsonvet docs",
      description: "The jsonvet reference, design notes, conformance matrix and decision records.",
      favicon: "/favicon.svg",
      social: [{ icon: "github", label: "jsonvet on GitHub", href: REPO }],
      sidebar: GROUPS.map((group) => ({
        label: group,
        items: [
          ...(group === "Start"
            ? [{ label: "Overview", link: "/docs/index.html" }, ...START.map(([label, link]) => ({ label, link }))]
            : []),
          ...NAV.filter((row) => row[2] === group).map(([src, label]) => ({
            label,
            link: `/docs/${pageOf(src).replace(/\/$/, "/index.html")}`,
          })),
        ],
      })),
      // Expressive Code adds an inline script and a `style` attribute to every token.
      expressiveCode: false,
      // The header bar and footer line are the playground's (chrome.css, header.html, footer.html); the
      // theme is its theme.js, so one choice serves both. Starlight's theme picker goes.
      customCss: ["../../playground/chrome.css", "./src/styles/jsonvet.css"],
      components: {
        Header: "./src/components/Header.astro",
        Footer: "./src/components/Footer.astro",
        ThemeProvider: "./src/components/ThemeProvider.astro",
        MobileMenuFooter: "./src/components/MobileMenuFooter.astro",
      },
      head: [
        meta({ property: "og:image", content: cardUrl }),
        meta({ property: "og:image:width", content: "1200" }),
        meta({ property: "og:image:height", content: "630" }),
        meta({ property: "og:image:alt", content: alt }),
        meta({ name: "twitter:card", content: "summary_large_image" }),
        // The search needs script; without it the button would do nothing.
        { tag: "noscript", content: "<style>.docs-search,.theme{display:none}</style>" },
      ],
    }),
    cspHash(),
  ],
});
