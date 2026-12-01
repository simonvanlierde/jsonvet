// Drives the built site in Chrome through the playground's stateful flows: the saved draft and
// Restore, the drop paths, typing that overtakes a pending load, the jump to a problem and the
// layout at phone width. Run from the repository root, after
// scripts/docs-site wrote site/ and with its packages installed. CHROME names another Chrome binary than /usr/bin/google-chrome.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtempSync, rmSync, symlinkSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const { chromium } = createRequire(resolve("scripts/docs-site/package.json"))("playwright-core");

// The pages' links are absolute under /jsonvet/, as on Pages, so the site is served at that path.
const root = mkdtempSync(join(tmpdir(), "e2e-"));
symlinkSync(resolve("site"), join(root, "jsonvet"));
const port = 20000 + Math.floor(Math.random() * 20000);
const server = spawn("python3", ["-m", "http.server", String(port), "--bind", "127.0.0.1", "--directory", root], { stdio: "ignore" });
let browser;
let failed = false;

async function open(width = 1280) {
  const page = await browser.newPage({ viewport: { width, height: 800 } });
  await page.goto(`http://127.0.0.1:${port}/jsonvet/`);
  await page.waitForFunction(() => !document.getElementById("input").disabled);
  return page;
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
      document.getElementById("input").dispatchEvent(new DragEvent("drop", { bubbles: true, cancelable: true, dataTransfer: data }));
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

  async "typing while a shared link opens keeps the typed text"(page) {
    await page.fill("#input", '{"shared": true}');
    await page.waitForFunction(() => location.hash.length > 1);
    const link = await page.evaluate(() => location.hash);
    await page.fill("#input", '{"mine": true}');
    await page.waitForFunction((link) => location.hash.length > 1 && location.hash !== link, link);
    await typeDuring(page, link);
    // The link decodes in well under a second; without the guard it would replace the text by then.
    await page.waitForTimeout(1000);
    assert.equal(await page.inputValue("#input"), '{"mine": true} typed');
  },

  async "a problem far along a long line scrolls into view"(page) {
    // Text on all four sides of the problem, so the browser's own scroll to the caret is not enough.
    const text = `${"\n".repeat(200)}[${"1, ".repeat(2000)}1 2, ${"1, ".repeat(2000)}1]${"\n".repeat(200)}`;
    await page.fill("#input", text);
    await page.locator(".note button").evaluate((button) => button.click());
    const box = await page.locator("#input").evaluate((el) => ({
      caret: el.selectionStart, left: el.scrollLeft, top: el.scrollTop, maxLeft: el.scrollWidth - el.clientWidth, maxTop: el.scrollHeight - el.clientHeight,
    }));
    assert.equal(box.caret, text.lastIndexOf(" 2"));
    // goTo centres the caret, so neither axis sits at an end.
    assert.ok(box.left > 0 && box.left < box.maxLeft && box.top > 0 && box.top < box.maxTop, JSON.stringify(box));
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
  // http.server takes a moment to listen; wait up to 5 s rather than race it.
  for (let i = 0; ; i++) {
    try {
      await fetch(`http://127.0.0.1:${port}/jsonvet/`);
      break;
    } catch (e) {
      if (i === 50) throw e;
      await new Promise((done) => setTimeout(done, 100));
    }
  }
  browser = await chromium.launch({ executablePath: process.env.CHROME || "/usr/bin/google-chrome", args: ["--no-sandbox"] });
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
} finally {
  await browser?.close();
  server.kill();
  rmSync(root, { recursive: true });
}
process.exit(failed ? 1 : 0);
