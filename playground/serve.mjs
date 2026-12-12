// Serves site/ at /jsonvet/, as on Pages, where the pages' links are absolute. `serve()` is what
// e2e.mjs uses; run as `node playground/serve.mjs [PORT]` from the repository root it serves for
// a person to browse (`just playground`).
import { spawn } from "node:child_process";
import { mkdtempSync, rmSync, symlinkSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

// Port 0 lets the OS pick a free one, so a clash cannot reach a foreign server; the bound port is
// read from python's "Serving HTTP on ... port N" line. A python that exits first (port taken)
// rejects with its stderr.
export async function serve(port = 0) {
  const root = mkdtempSync(join(tmpdir(), "site-"));
  symlinkSync(resolve("site"), join(root, "jsonvet"));
  const child = spawn(
    "python3",
    ["-u", "-m", "http.server", String(port), "--bind", "127.0.0.1", "--directory", root],
    { stdio: ["ignore", "pipe", "pipe"] },
  );
  const close = () => {
    child.kill();
    rmSync(root, { recursive: true, force: true });
  };
  let out = "";
  let err = "";
  child.stderr.on("data", (d) => {
    err += d;
  });
  try {
    const bound = await new Promise((done, fail) => {
      child.once("close", (code) => fail(new Error(`http.server exited (${code}) before listening: ${err.trim()}`)));
      child.stdout.on("data", (d) => {
        out += d;
        const m = out.match(/Serving HTTP on \S+ port (\d+)/);
        if (m) done(m[1]);
      });
    });
    return { base: `http://127.0.0.1:${bound}/jsonvet/`, close };
  } catch (e) {
    close();
    throw e;
  }
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const { base, close } = await serve(Number(process.argv[2] ?? 8000));
  console.log(base);
  const stop = () => {
    close();
    process.exit(0);
  };
  process.on("SIGINT", stop);
  process.on("SIGTERM", stop);
}
