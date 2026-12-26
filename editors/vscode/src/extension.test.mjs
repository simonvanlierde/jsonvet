import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { registerHooks } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { setImmediate } from "node:timers/promises";

let imports = 0;
const noBuiltIn = { getExtension: () => undefined };

// Imports a fresh copy of the real extension with these VS Code API and language client stand-ins.
async function withExtension(modules, run) {
  imports += 1;
  const id = imports;
  const mocks = Object.assign(globalThis, { jsonvetTestModules: { extensions: noBuiltIn, ...modules } });
  const hooks = registerHooks({
    resolve(specifier, context, nextResolve) {
      // The id makes each data: URL new, so the module is evaluated again with these stand-ins.
      const source =
        specifier === "vscode"
          ? `export const {workspace, window = {}, commands = {}, extensions} = globalThis.jsonvetTestModules; export const ConfigurationTarget = {}; // ${id}`
          : specifier === "vscode-languageclient/node"
            ? `export const {LanguageClient} = globalThis.jsonvetTestModules; // ${id}`
            : undefined;
      return source
        ? { url: `data:text/javascript,${encodeURIComponent(source)}`, shortCircuit: true }
        : nextResolve(specifier, context);
    },
  });
  try {
    await run(await import(`./extension.ts?${id}`));
  } finally {
    hooks.deregister();
    Reflect.deleteProperty(mocks, "jsonvetTestModules");
  }
}

test("replays settings changed during startup or a restart without overlapping restarts", async () => {
  const handshakes = Array.from({ length: 4 }, () => Promise.withResolvers());
  const limits = [];
  const listeners = [];
  let maxProblems = 0;
  let stops = 0;
  const change = (key) => {
    for (const notify of listeners) {
      notify({ affectsConfiguration: (section) => section === key });
    }
  };
  const workspace = {
    getConfiguration: (section) => ({
      get: (key, fallback) => (section === "jsonvet" && key === "maxProblems" ? maxProblems : fallback),
    }),
    onDidChangeConfiguration: (notify) => {
      listeners.push(notify);
      return { dispose: () => undefined };
    },
  };
  class LanguageClient {
    constructor(_id, _name, _server, options) {
      this.options = options;
    }
    start() {
      const handshake = handshakes[limits.length];
      limits.push(this.options.initializationOptions().maxProblems);
      return handshake.promise;
    }
    restart() {
      return this.start();
    }
    async stop() {
      stops += 1;
    }
  }

  await withExtension({ workspace, LanguageClient }, async (extension) => {
    const context = { extensionPath: "/missing", subscriptions: [], workspaceState: { get: () => undefined } };
    const activated = extension.activate(context);
    assert.deepEqual(limits, [0]);

    maxProblems = 1000;
    change("jsonvet.maxProblems");
    assert.deepEqual(limits, [0]);
    handshakes[0].resolve();
    await activated;
    assert.deepEqual(limits, [0, 1000]);

    maxProblems = 500;
    change("jsonvet.maxProblems");
    maxProblems = 200;
    change("jsonvet.maxProblems");
    assert.deepEqual(limits, [0, 1000]);
    handshakes[1].resolve();
    await setImmediate();
    assert.deepEqual(limits, [0, 1000, 200]);
    handshakes[2].resolve();
    await setImmediate();

    change("json.validate.enable");
    assert.deepEqual(limits, [0, 1000, 200, 200]);
    maxProblems = 1;
    change("jsonvet.maxProblems");
    const stopped = extension.deactivate();
    assert.equal(stops, 0);
    handshakes[3].resolve();
    await stopped;
    assert.deepEqual(limits, [0, 1000, 200, 200]);
    assert.equal(stops, 1);
  });
});

test("a missing or pre-3.4 program gets a message, which opens jsonvet.path; other start failures reject", async () => {
  let failure = new Error("spawn jsonvet ENOENT");
  const messages = [];
  const executed = [];
  let disposed = 0;
  let path;
  // Stand-ins for jsonvet that only answer --version, so the host's own jsonvet plays no part.
  const bin = mkdtempSync(join(tmpdir(), "jsonvet-version-"));
  const fake = (name, version) => {
    const file = join(bin, name);
    writeFileSync(file, `#!/bin/sh\necho "jsonvet ${version}"\n`, { mode: 0o755 });
    return file;
  };
  const current = fake("current", "4.1.0");
  const old = fake("old", "3.2.0");
  const workspace = {
    getConfiguration: () => ({ get: (key, fallback) => (key === "path" ? path : fallback) }),
    onDidChangeConfiguration: () => ({ dispose: () => undefined }),
  };
  const window = {
    showErrorMessage: async (...args) => {
      messages.push(args);
      return "Open setting";
    },
  };
  const commands = {
    executeCommand: async (...args) => {
      executed.push(args);
    },
  };
  class LanguageClient {
    start() {
      return Promise.reject(failure);
    }
    dispose() {
      disposed += 1;
      // As the real client's does when its server never ran.
      return Promise.reject(new Error("Client is not running and can't be stopped."));
    }
  }
  await withExtension({ workspace, window, commands, LanguageClient }, async (extension) => {
    const context = { extensionPath: "/missing", subscriptions: [], workspaceState: { get: () => undefined } };
    await extension.activate(context);
    await setImmediate();
    assert.equal(messages.length, 1);
    assert.match(messages[0][0], /^jsonvet was not found \(tried "jsonvet"\)/);
    assert.equal(messages[0][1], "Open setting");
    assert.deepEqual(executed, [["workbench.action.openSettings", "jsonvet.path"]]);
    assert.equal(disposed, 1);

    failure = new Error("Pending response rejected since connection got disposed");
    path = old;
    await extension.activate(context);
    await setImmediate();
    assert.equal(messages.length, 2);
    assert.equal(messages[1][0].startsWith(`jsonvet 3.2.0 (tried "${old}") has no language server`), true);
    assert.equal(disposed, 2);

    failure = new Error("Server process exited with code 2");
    path = current;
    await assert.rejects(extension.activate(context), failure);
    assert.equal(messages.length, 2);
  });
  rmSync(bin, { recursive: true });
});

test("runs the jsonvet bundled with the extension when jsonvet.path is empty", async () => {
  const { mkdtemp, mkdir, writeFile, rm } = await import("node:fs/promises");
  const { join } = await import("node:path");
  const { tmpdir } = await import("node:os");
  const extensionPath = await mkdtemp(join(tmpdir(), "jsonvet-extension-"));
  const bundled = join(extensionPath, "bin", process.platform === "win32" ? "jsonvet.exe" : "jsonvet");
  await mkdir(join(extensionPath, "bin"));
  await writeFile(bundled, "");
  const commands = [];
  const failure = new Error("stop after the command is chosen");
  const workspace = {
    getConfiguration: () => ({ get: (_key, fallback) => fallback }),
    onDidChangeConfiguration: () => ({ dispose() {} }),
  };
  class LanguageClient {
    constructor(_id, _name, server) {
      commands.push(server.command);
    }
    start() {
      return Promise.reject(failure);
    }
  }
  try {
    await withExtension({ workspace, LanguageClient }, async (extension) => {
      const context = { extensionPath, subscriptions: [], workspaceState: { get: () => undefined } };
      await assert.rejects(extension.activate(context), failure);
    });
  } finally {
    await rm(extensionPath, { recursive: true });
  }
  assert.deepEqual(commands, [bundled]);
});

test("runs jsonvet.path when set, else the bundled jsonvet, else jsonvet from PATH", async () => {
  const extensionPath = mkdtempSync(join(tmpdir(), "jsonvet-ext-"));
  const bundled = join(extensionPath, "bin", process.platform === "win32" ? "jsonvet.exe" : "jsonvet");
  mkdirSync(join(extensionPath, "bin"));
  writeFileSync(bundled, "");
  let setting = "";
  const commands = [];
  const workspace = {
    getConfiguration: () => ({ get: (key, fallback) => (key === "path" ? setting : fallback) }),
    onDidChangeConfiguration: () => ({ dispose: () => undefined }),
    workspaceFolders: undefined,
  };
  class LanguageClient {
    constructor(_id, _name, server) {
      commands.push(server.command);
    }
    async start() {}
  }
  try {
    await withExtension({ workspace, LanguageClient }, async (extension) => {
      const activate = (path) =>
        extension.activate({ extensionPath: path, subscriptions: [], workspaceState: { get: () => true } });
      await activate(extensionPath);
      setting = "/opt/jsonvet";
      await activate(extensionPath);
      setting = "";
      await activate("/missing");
    });
  } finally {
    rmSync(extensionPath, { recursive: true });
  }
  assert.deepEqual(commands, [bundled, "/opt/jsonvet", "jsonvet"]);
});

// Runs the extension with one open file per language. `editor` holds the state a test changes:
// whether the built-in JSON extension is there, and the user's json.validate.enable.
async function withOpenFiles(editor, run) {
  const languages = ["json", "jsonc", "jwcc", "json5", "jsonl"];
  const listeners = [];
  const questions = [];
  let restarts = 0;
  let middleware;
  const workspace = {
    getConfiguration: (section) => ({
      get(key, fallback) {
        if (section !== "json" || key !== "validate.enable") {
          return fallback;
        }
        // As in VS Code: the default is registered only while the built-in extension is there.
        return editor.setting ?? (editor.builtIn ? true : fallback);
      },
    }),
    onDidChangeConfiguration: (notify) => {
      listeners.push(notify);
      return { dispose: () => undefined };
    },
    workspaceFolders: [{}],
    textDocuments: languages.map((languageId) => ({ uri: `file:///a.${languageId}`, languageId })),
  };
  const extensions = {
    getExtension: (id) => (id === "vscode.json-language-features" && editor.builtIn ? { id } : undefined),
  };
  const window = {
    showInformationMessage: async (message) => {
      questions.push(message);
    },
  };
  class LanguageClient {
    constructor(_id, _name, _server, options) {
      this.options = options;
      middleware = options.middleware;
    }
    async start() {
      this.options.initializationOptions();
    }
    async restart() {
      restarts += 1;
      this.options.initializationOptions();
    }
  }
  await withExtension({ workspace, window, extensions, LanguageClient }, async (extension) => {
    await extension.activate({
      extensionPath: "/missing",
      subscriptions: [],
      workspaceState: { get: () => undefined },
    });
    await run({
      questions,
      restarts: () => restarts,
      // VS Code sends the settings event for both: the built-in extension registers the default.
      async change(next) {
        Object.assign(editor, next);
        for (const notify of listeners) {
          notify({ affectsConfiguration: (section) => section === "json.validate.enable" });
        }
        await setImmediate();
      },
      // The languages in which a syntax error and a duplicate key both reach the user.
      complete: () =>
        languages.filter((languageId) => {
          let shown = [];
          middleware.handleDiagnostics(
            `file:///a.${languageId}`,
            [{ code: "syntax" }, { code: "duplicate-key" }],
            (_uri, kept) => {
              shown = kept;
            },
          );
          return shown.length === 2;
        }),
    });
  });
}

const everyLanguage = ["json", "jsonc", "jwcc", "json5", "jsonl"];
const notBuiltIn = ["jwcc", "json5", "jsonl"];

for (const [name, editor, complete, asks] of [
  ["disabled or not shipped", { builtIn: false }, everyLanguage, 0],
  ["disabled, json.validate.enable still set to true", { builtIn: false, setting: true }, everyLanguage, 0],
  ["on by default", { builtIn: true }, notBuiltIn, 1],
  ["on, json.validate.enable set to true", { builtIn: true, setting: true }, notBuiltIn, 1],
  ["on, json.validate.enable set to false", { builtIn: true, setting: false }, everyLanguage, 0],
]) {
  test(`leaves syntax errors to VS Code only when it reports them: built-in JSON extension ${name}`, async () => {
    await withOpenFiles(editor, (state) => {
      assert.deepEqual(state.complete(), complete);
      assert.equal(state.questions.length, asks);
    });
  });
}

test("checks again when the built-in JSON extension or its setting changes", async () => {
  await withOpenFiles({ builtIn: false, setting: true }, async (state) => {
    await state.change({ builtIn: true });
    assert.equal(state.restarts(), 1);
    assert.deepEqual(state.complete(), notBuiltIn);
    await state.change({ setting: false });
    assert.equal(state.restarts(), 2);
    assert.deepEqual(state.complete(), everyLanguage);
    await state.change({ setting: true });
    assert.equal(state.restarts(), 3);
    assert.deepEqual(state.complete(), notBuiltIn);
  });
});
