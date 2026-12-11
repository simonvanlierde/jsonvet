// Saves screenshots of the playground and three docs pages, on a desktop and a phone width, in
// light and dark, into `out`, so a pull request's pages can be looked at without running them.
// The folder and file names (`desktop-light.png`, `docs-usage-phone-dark.png`) are what the
// `screenshots` job in pages.yml links.
import { mkdirSync, readdirSync } from "node:fs";

const PAGES = {
  playground: "",
  "docs-usage": "docs/usage.html",
  "docs-conformance": "docs/conformance.html",
  "docs-matrix": "docs/matrix.html",
};
const SIZES = { desktop: { width: 1440, height: 900 }, phone: { width: 390, height: 900 } };

export async function screenshots(browser, base, out) {
  mkdirSync(out, { recursive: true });
  for (const [page, path] of Object.entries(PAGES)) {
    for (const [size, viewport] of Object.entries(SIZES)) {
      for (const colorScheme of ["light", "dark"]) {
        const tab = await browser.newPage({ viewport, colorScheme });
        await tab.goto(base + path);
        if (page === "playground") await tab.waitForFunction(() => !document.getElementById("input").disabled);
        await tab.waitForLoadState("networkidle");
        const name = page === "playground" ? `${size}-${colorScheme}` : `${page}-${size}-${colorScheme}`;
        await tab.screenshot({ path: `${out}/${name}.png` });
        await tab.close();
      }
    }
  }
  console.log(readdirSync(out).sort().join("\n"));
}
