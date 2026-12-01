// Serves site/ at /jsonvet/, as on Pages, where the pages' links are absolute. `serve()` is what
// e2e.mjs uses; run as `node playground/serve.mjs [PORT]` from the repository root it serves for
// a person to browse (`just playground`).
import { spawn } from "node:child_process";
import { mkdtempSync, rmSync, symlinkSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

export async function serve(port = 20000 + Math.floor(Math.random() * 20000)) {
  const root = mkdtempSync(join(tmpdir(), "site-"));
  symlinkSync(resolve("site"), join(root, "jsonvet"));
  const child = spawn("python3", ["-m", "http.server", String(port), "--bind", "127.0.0.1", "--directory", root], { stdio: "ignore" });
  const base = `http://127.0.0.1:${port}/jsonvet/`;
  const close = () => {
    child.kill();
    rmSync(root, { recursive: true });
  };
  // http.server takes a moment to listen; wait up to 5 s rather than race it.
  for (let i = 0; ; i++) {
    try {
      await fetch(base);
      return { base, close };
    } catch (e) {
      if (i === 50) {
        close();
        throw e;
      }
      await new Promise((done) => setTimeout(done, 100));
    }
  }
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const { base, close } = await serve(Number(process.argv[2] ?? 8000));
  console.log(base);
  process.on("SIGINT", () => (close(), process.exit(0)));
  process.on("SIGTERM", () => (close(), process.exit(0)));
}
