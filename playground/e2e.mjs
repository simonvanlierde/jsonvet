// Drives the built site in Chrome through the playground's stateful flows: the saved draft and
// Restore, the drop paths, typing that overtakes a pending load, the jump to a problem and the
// layout at phone width, and that the sample's verdict and a docs page load under their CSP. Run
// from the repository root, after scripts/docs-site wrote site/ and with its packages installed.
// `--screenshots DIR` saves screenshots instead of running the tests. `--page-weight` checks the
// built pages' cold loads. CHROME names another Chrome binary than /usr/bin/google-chrome.
import assert from "node:assert/strict";
import { readdirSync } from "node:fs";
import { createRequire } from "node:module";
import { relative, resolve, sep } from "node:path";
import { screenshots } from "./screenshots.mjs";
import { serve } from "./serve.mjs";

const { chromium } = createRequire(resolve("scripts/docs-site/package.json"))("playwright-core");

let server;
let browser;
let failed = false;

async function open(width = 1280, path = "") {
  const page = await browser.newPage({ viewport: { width, height: 800 } });
  await page.goto(server.base + path);
  await page.waitForFunction(() => !document.getElementById("input")?.disabled);
  return page;
}

async function pageWeight() {
  // The playground loads WebAssembly. The conformance pages carry more data in their HTML.
  const budgets = { "index.html": 512, "docs/conformance.html": 384, "docs/matrix.html": 1152 };
  const docs = readdirSync("site/docs", { recursive: true, withFileTypes: true })
    .filter((entry) => entry.isFile() && entry.name.endsWith(".html"))
    .map((entry) => relative("site", resolve(entry.parentPath, entry.name)).split(sep).join("/"))
    .sort();
  assert.ok(docs.length, "the docs must be built before checking page weight");
  for (const path of ["index.html", "404.html", ...docs]) {
    // Every page gets a fresh context. Count decoded bytes so hosting compression cannot change the budget.
    const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
    try {
      const timingLimit = 1024;
      await page.addInitScript((limit) => {
        performance.setResourceTimingBufferSize(limit);
        performance.addEventListener("resourcetimingbufferfull", () => performance.mark("page-weight-buffer-full"));
      }, timingLimit);
      const response = await page.goto(server.base + path);
      assert.ok(response?.ok(), `could not load ${path}`);
      if (path === "index.html") await page.waitForFunction(() => !document.getElementById("input")?.disabled);
      // Starlight loads the search UI during idle time, without the reader opening search.
      if (await page.locator("site-search").count())
        await page.waitForSelector("#starlight__search input", { state: "attached" });
      const { bytes, wasm, full } = await page.evaluate(async (limit) => {
        await document.fonts.ready;
        const resources = performance.getEntriesByType("resource");
        const bytes = [...performance.getEntriesByType("navigation"), ...resources].reduce(
          (sum, entry) => sum + entry.decodedBodySize,
          0,
        );
        const wasm = resources.some(
          (entry) => new URL(entry.name).pathname.endsWith(".wasm") && entry.decodedBodySize > 0,
        );
        const full = resources.length >= limit || performance.getEntriesByName("page-weight-buffer-full").length > 0;
        return { bytes, wasm, full };
      }, timingLimit);
      assert.ok(!full, `${path}: the resource timing buffer filled`);
      if (path === "index.html") assert.ok(wasm, "the playground's WebAssembly must be loaded");
      const used = Math.ceil(bytes / 1024);
      const budget = budgets[path] ?? 320;
      const result = `${path}: ${used} KiB (budget ${budget} KiB)`;
      assert.ok(used <= budget, result);
      console.log(result);
    } finally {
      await page.close();
    }
  }
}

// Dispatches a drop of one file on the text; its arrayBuffer() takes `delay` ms. A number for
// `bytes` makes that many zero bytes in the page.
const drop = (page, bytes, delay = 0) =>
  page.evaluate(
    ([bytes, delay]) => {
      bytes = typeof bytes === "number" ? new Uint8Array(bytes) : bytes;
      const file = new File([new Uint8Array(bytes)], "dropped.json");
      file.arrayBuffer = () =>
        new Promise((done) =>
          setTimeout(() => {
            done(new Uint8Array(bytes).buffer);
            window.dropRead = true;
          }, delay),
        );
      const data = new DataTransfer();
      data.items.add(file);
      // Chrome's dataTransfer.files hands out copies, so hand the page this very file.
      Object.defineProperty(data, "files", { value: [file] });
      document
        .getElementById("input")
        .dispatchEvent(new DragEvent("drop", { bubbles: true, cancelable: true, dataTransfer: data }));
    },
    [typeof bytes === "number" ? bytes : [...bytes], delay],
  );

// Types into the text from inside the page, so it lands in the same task as `setup`.
const typeDuring = (page, setup) =>
  page.evaluate((setup) => {
    const input = document.getElementById("input");
    const type = () => {
      input.value += " typed";
      input.dispatchEvent(new Event("input"));
    };
    if (setup === "big") {
      document.getElementById("try").click();
      type();
    } else {
      // Added after main.mjs's listener, so this runs while its decode of the link is pending.
      addEventListener("hashchange", type, { once: true });
      location.hash = setup;
    }
  }, setup);

const tests = {
  async "Restore brings back the text and the caret"(page) {
    const input = page.locator("#input");
    const sample = await input.inputValue();
    await input.focus();
    await page.keyboard.press("Control+End");
    await page.keyboard.type(" // mine");
    await input.evaluate((el) => el.setSelectionRange(10, 20));
    const typed = await input.inputValue();
    await page.click("#back");
    assert.equal(await input.inputValue(), sample);
    await page.click("#restore");
    assert.equal(await input.inputValue(), typed);
    assert.deepEqual(await input.evaluate((el) => [el.selectionStart, el.selectionEnd]), [10, 20]);
    assert.ok(await page.locator("#restore").isHidden());
  },

  async "a drop of invalid UTF-8 shows and announces the error"(page) {
    const before = await page.inputValue("#input");
    await drop(page, [0x7b, 0xff, 0xfe, 0x7d]);
    await page.waitForSelector("#drop-error:not([hidden])");
    assert.match(await page.textContent("#drop-error"), /invalid UTF-8/);
    await page.waitForFunction(() => /invalid UTF-8/.test(document.getElementById("share-status").textContent));
    assert.equal(await page.inputValue("#input"), before);
  },

  async "a slow drop overtaken by typing keeps the typed text"(page) {
    await page.focus("#input");
    await drop(page, [...new TextEncoder().encode('{"dropped": true}')], 600);
    await page.keyboard.type("typed");
    // Check only once the read has finished, so a slow runner cannot pass this before the guard runs.
    await page.waitForFunction(() => window.dropRead);
    await page.evaluate(() => new Promise(requestAnimationFrame));
    const value = await page.inputValue("#input");
    assert.ok(value.includes("typed") && !value.includes('"dropped"'), value);
  },

  async "a drop over 10 MB is refused without reading it"(page) {
    const before = await page.inputValue("#input");
    await drop(page, (10 << 20) + 1);
    await page.waitForSelector("#drop-error:not([hidden])");
    assert.match(await page.textContent("#drop-error"), /over 10 MB/);
    assert.equal(await page.inputValue("#input"), before);
    assert.ok(!(await page.evaluate(() => window.dropRead)));
  },

  async "typing while hosts.json builds keeps the typed text"(page) {
    await typeDuring(page, "big");
    await page.waitForFunction(() => document.getElementById("try").textContent.startsWith("hosts.json ("));
    await page.evaluate(() => new Promise(requestAnimationFrame));
    assert.match(await page.inputValue("#input"), / typed$/);
    assert.notEqual(await page.textContent("#name"), "hosts.json");
  },

  async "the address bar holds the text only once Copy share link is pressed"(page) {
    await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
    await page.fill("#input", '{"token": "secret"}');
    // The old page wrote the link 500 ms after the last key.
    await page.waitForTimeout(1000);
    assert.equal(await page.evaluate(() => location.hash), "");
    await page.click("#share");
    await page.waitForFunction(() => location.hash.length > 1);
    assert.equal(await page.evaluate(() => navigator.clipboard.readText()), await page.evaluate(() => location.href));
    // The next edit makes the link stale, so it leaves the address bar.
    await page.locator("#input").press("End");
    await page.keyboard.type(" ");
    assert.equal(await page.evaluate(() => location.hash), "");
  },

  async "typing while a shared link opens keeps the typed text"(page) {
    await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
    await page.fill("#input", '{"shared": true}');
    await page.click("#share");
    await page.waitForFunction(() => location.hash.length > 1);
    const link = await page.evaluate(() => location.hash);
    await page.fill("#input", '{"mine": true}');
    await page.waitForFunction(() => location.hash === "");
    await typeDuring(page, link);
    // The link decodes in well under a second; without the guard it would replace the text by then.
    await page.waitForTimeout(1000);
    assert.equal(await page.inputValue("#input"), '{"mine": true} typed');
  },

  async "a problem far along a long line scrolls into view"(page) {
    // Text on all four sides of the problem, so the browser's own scroll to the caret is not enough.
    const text = `${"\n".repeat(200)}[${"1, ".repeat(2000)}1 2, ${"1, ".repeat(2000)}1]${"\n".repeat(200)}`;
    await page.fill("#input", text);
    // On a slow machine the check waits for a pause, and until then the sample's note is there.
    await page.waitForFunction(() => document.getElementById("lines").textContent === "400 lines");
    await page.locator(".note button").evaluate((button) => button.click());
    const box = await page.locator("#input").evaluate((el) => ({
      caret: el.selectionStart,
      left: el.scrollLeft,
      top: el.scrollTop,
      maxLeft: el.scrollWidth - el.clientWidth,
      maxTop: el.scrollHeight - el.clientHeight,
    }));
    assert.equal(box.caret, text.lastIndexOf(" 2"));
    // goTo centres the caret, so neither axis sits at an end.
    assert.ok(box.left > 0 && box.left < box.maxLeft && box.top > 0 && box.top < box.maxTop, JSON.stringify(box));
  },

  async "one keystroke in 5,000 lines touches a few nodes"(page) {
    // Not page.fill: Chrome's insertText slows down with every newline, and 5,000 of them took over 30 s.
    await page.locator("#input").evaluate((input) => {
      input.value = `[\n${"1,\n".repeat(4997)}1\n]`;
      input.dispatchEvent(new Event("input"));
    });
    await page.waitForFunction(() => document.getElementById("layer").children.length === 5000);
    await page.evaluate(() => new Promise((done) => setTimeout(done, 500)));
    // A record and each node it adds or removes count: replacing every row is thousands.
    await page.evaluate(() => {
      window.touched = 0;
      const seen = new MutationObserver((records) => {
        for (const r of records) window.touched += 1 + r.addedNodes.length + r.removedNodes.length;
      });
      for (const id of ["layer", "gutter"])
        seen.observe(document.getElementById(id), {
          subtree: true,
          childList: true,
          attributes: true,
          characterData: true,
        });
      const input = document.getElementById("input");
      input.focus();
      input.setSelectionRange(2 + 3 * 2500, 2 + 3 * 2500);
    });
    await page.keyboard.type("2");
    await page.evaluate(() => new Promise((done) => setTimeout(done, 500)));
    assert.equal(await page.locator("#layer").evaluate((el) => el.children.length), 5000);
    const touched = await page.evaluate(() => window.touched);
    assert.ok(touched > 0 && touched <= 10, `${touched} nodes touched`);
  },

  async "Format sets a large text at once and Ctrl+Z brings the old one back"(page) {
    // 8,000 lines, 390 kB. The markup must stay text, and the last newline must stay one newline.
    const item = '"<img src=x onerror=alert(1)> &amp; é"';
    const text = `[\n${Array(8000).fill(item).join(",\n")}]`;
    const input = page.locator("#input");
    const took = await input.evaluate((el, text) => {
      el.value = text;
      el.dispatchEvent(new Event("input"));
      el.setSelectionRange(10, 20);
      const start = performance.now();
      document.getElementById("format").click();
      return performance.now() - start;
    }, text);
    assert.ok((await input.inputValue()) === `[\n${Array(8000).fill(`  ${item}`).join(",\n")}\n]\n`, "formatted text");
    assert.ok(took < 10_000, `Format took ${Math.round(took)} ms`);
    await input.press("Control+z");
    assert.ok((await input.inputValue()) === text, "text after undo");
    assert.deepEqual(await input.evaluate((el) => [el.selectionStart, el.selectionEnd]), [10, 20]);
  },

  async "after a slow check the next one waits for a pause in typing"(page) {
    // Whether a check runs in the next frame, when the clock moves `step` ms each time it is read.
    const atOnce = (step) =>
      page.locator("#input").evaluate(async (el, step) => {
        let now = 0;
        performance.now = () => (now += step);
        const lines = document.getElementById("lines");
        const set = (text) => {
          el.value = text;
          el.dispatchEvent(new Event("input"));
        };
        set("1\n2");
        while (lines.textContent !== "2 lines") await new Promise((done) => setTimeout(done, 10));
        set("1\n2\n3");
        await new Promise(requestAnimationFrame);
        const checked = lines.textContent === "3 lines";
        while (lines.textContent !== "3 lines") await new Promise((done) => setTimeout(done, 10));
        return checked;
      }, step);
    assert.equal(await atOnce(60), false);
    assert.equal(await atOnce(0), true);
  },

  async "a trailing comma's note applies its own fix"(page) {
    await page.locator('[data-dialect="json"]').check({ force: true });
    await page.fill("#input", "[1,]");
    await page.locator(".note .apply").click();
    assert.equal(await page.inputValue("#input"), "[1]");
  },

  async "the gutter's problem numbers follow the text while its rows stay"(page) {
    const numbered = () =>
      page.locator("#gutter div[data-n]").evaluateAll((rows) => rows.map((r) => [r.textContent, r.dataset.n]));
    await page.fill("#input", '{"a": 1,\n"a": 2}');
    await page.waitForFunction(() => document.getElementById("gutter").children.length === 2);
    assert.deepEqual(await numbered(), [["2", "1"]]);
    await page.fill("#input", '{"a": 1,\n"b": 2}');
    await page.waitForFunction(() => !document.querySelector("#gutter div[data-n]"));
  },

  async "the sample's verdict says it parses but a rule flags it"() {
    const page = await open();
    await page.waitForFunction(() => document.getElementById("status").textContent.includes("rules found"));
    assert.equal(await page.textContent("#status"), "Parses as JSON5, but rules found 1 error.");
    await page.close();
  },

  async "an empty text gets no marks and asks for a text"(page) {
    await page.fill("#input", "");
    await page.waitForFunction(
      () => document.getElementById("status").textContent === "Paste or drop a file to check it.",
    );
    assert.equal(await page.locator("#layer mark, #paths path, #problems li").count(), 0);
    assert.ok(await page.locator("#syntax-note").isHidden());
    // No stage judges it either: every one says "empty", with no error mark or count.
    await page.waitForFunction(() =>
      [...document.querySelectorAll(".stages .v")].every((v) => v.textContent === "empty"),
    );
    assert.equal(await page.locator(".stages .shape").count(), 0);
  },

  async "a problem naming a punctuation mark says its name"(page) {
    await page.fill("#input", '{"a": 1 "b": 2}');
    await page.getByRole("button", { name: "missing comma, 1:8, error" }).waitFor();
    assert.equal(await page.locator(".note .msg code.glyph").textContent(), ",");
  },

  async "a docs page loads and runs its theme and search scripts under its CSP"() {
    const page = await open(1280, "docs/usage.html");
    // theme.js paints the header's theme button, and the search script enables the search button.
    await page.waitForSelector("h1#_top");
    await page.waitForSelector("#theme[data-theme]");
    await page.waitForSelector("button[data-open-modal]:not([disabled])");
    await page.close();
  },

  async "the docs' own controls are square and flat, as DESIGN.md has them"() {
    for (const width of [400, 1440]) {
      const page = await open(width, "docs/usage.html");
      const controls = [
        "button[data-open-modal]",
        ".pagination-links a",
        ...(width < 800 ? [".sl-menu-button", "mobile-starlight-toc .toggle"] : []),
      ];
      for (const selector of controls) {
        const { radius, shadow, background } = await page
          .locator(selector)
          .first()
          .evaluate((el) => {
            const s = getComputedStyle(el);
            return { radius: s.borderRadius, shadow: s.boxShadow, background: s.backgroundColor };
          });
        assert.equal(radius, "0px", `${width} ${selector}: border-radius`);
        assert.equal(shadow, "none", `${width} ${selector}: box-shadow`);
        assert.equal(background, "rgba(0, 0, 0, 0)", `${width} ${selector}: no fill`);
      }
      await page.close();
    }
  },

  async "every control in a docs page's bar takes a 44 px tap"() {
    for (const width of [320, 400, 1280]) {
      const page = await open(width, "docs/usage.html");
      const small = await page.evaluate(() =>
        [...document.querySelectorAll(".bar a, .bar button, .sl-menu-button")]
          .filter((el) => el.getClientRects().length)
          .filter((el) => {
            const r = el.getBoundingClientRect();
            const [x, y] = [r.left + r.width / 2, r.top + r.height / 2];
            // A tap 21 px above or below the centre lands on the control; for a button, also beside it.
            const probes = [
              [x, y - 21],
              [x, y + 21],
              ...(el.matches("button")
                ? [
                    [x - 21, y],
                    [x + 21, y],
                  ]
                : []),
            ];
            return probes.some(([px, py]) => !el.contains(document.elementFromPoint(px, py)));
          })
          .map((el) => el.textContent.trim() || el.getAttribute("aria-label") || el.className),
      );
      await page.close();
      assert.deepEqual(small, [], `${width} px`);
    }
  },

  async "the header bar fits on every page at 320 px"() {
    for (const path of ["", "docs/", "docs/usage.html"]) {
      const page = await open(320, path);
      const right = await page.evaluate(() => {
        const edge = document.documentElement.clientWidth;
        return [...document.querySelectorAll(".bar a, .bar button, .sl-menu-button")]
          .filter((el) => el.getClientRects().length && el.getBoundingClientRect().right > edge + 0.5)
          .map((el) => el.textContent.trim() || el.className);
      });
      await page.close();
      assert.deepEqual(right, [], path || "playground");
    }
  },

  async "nothing overflows sideways at 320 px"() {
    const page = await open(320);
    const wide = await page.evaluate(() => {
      const right = document.documentElement.clientWidth + 0.5;
      const boxes = [...document.querySelectorAll(".stages, .tools, .proof, .editor, .panel:not([hidden])")];
      return [
        ...(document.documentElement.scrollWidth > right ? ["page"] : []),
        ...boxes.filter((el) => el.getBoundingClientRect().right > right).map((el) => el.id || el.className),
      ];
    });
    await page.close();
    assert.deepEqual(wide, []);
  },
};

try {
  server = await serve();
  browser = await chromium.launch({
    executablePath: process.env.CHROME || "/usr/bin/google-chrome",
    args: ["--no-sandbox", "--hide-scrollbars"],
  });
  const shots = process.argv.indexOf("--screenshots");
  if (shots > 0) {
    await screenshots(browser, server.base, process.argv[shots + 1]);
  } else if (process.argv.includes("--page-weight")) {
    await pageWeight();
  } else {
    for (const [name, test] of Object.entries(tests)) {
      const page = test.length ? await open() : undefined;
      try {
        await test(page);
        console.log(`ok   ${name}`);
      } catch (e) {
        failed = true;
        console.error(`FAIL ${name}\n${e.stack}`);
      }
      await page?.close();
    }
  }
} finally {
  await browser?.close();
  server?.close();
}
process.exit(failed ? 1 : 0);
