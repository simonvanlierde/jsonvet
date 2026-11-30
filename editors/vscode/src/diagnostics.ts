// No `vscode` import here, so `node --test` can load this file outside the editor.

/// The rules whose problems VS Code's own JSON validation also reports in JSON and JSONC files:
/// its parser reports syntax errors, and its validator duplicate keys.
const BUILT_IN = new Set(["syntax", "duplicate-key"]);

/// A diagnostic's code as VS Code gives it: with a link to the rule's help, an object.
type Code = string | number | { value: string | number } | undefined;

/// `diagnostics` for a document in `languageId`, without those VS Code's own JSON validation also
/// reports while `builtIn`, its `json.validate.enable`, is on. Schema problems stay: VS Code checks
/// the schemas it knows, such as SchemaStore's, and jsonvet the local ones its settings name.
export function withoutBuiltIn<D extends { code?: Code }>(languageId: string, builtIn: boolean, diagnostics: D[]): D[] {
  if (!builtIn || (languageId !== "json" && languageId !== "jsonc")) {
    return diagnostics;
  }
  return diagnostics.filter(({ code }) => !BUILT_IN.has(String(typeof code === "object" ? code.value : code)));
}

/// The language of the open document at `uri`, or "" when it is not open, which keeps everything.
/// Compares by string, as VS Code hands the middleware a different `Uri` object than the document's.
export function languageIdOf(
  documents: readonly { uri: { toString(): string }; languageId: string }[],
  uri: { toString(): string },
): string {
  return documents.find((open) => open.uri.toString() === uri.toString())?.languageId ?? "";
}

/// Whether to ask about turning VS Code's JSON validation off: only with a folder open, while it
/// is on, and when the workspace has not answered before.
export function shouldAskAboutBuiltIn(hasFolder: boolean, builtIn: boolean, asked: boolean): boolean {
  return hasFolder && builtIn && !asked;
}

/// What to do with the answer to that question. No choice, a closed message, remembers nothing.
export function afterAnswer<T extends string>(
  choice: T | undefined,
  turnOff: T,
): { remember: boolean; disable: boolean } {
  return { remember: choice !== undefined, disable: choice === turnOff };
}

/// The program to run as the server: the `jsonvet.path` setting when set, else the jsonvet bundled
/// with a platform package, else `jsonvet` from PATH, as in the universal package.
export function serverCommand(setting: string | undefined, bundled: string | undefined): string {
  return setting || bundled || "jsonvet";
}

/// The error message for a `jsonvet` that cannot be started because the program is missing, or
/// undefined for any other failure. vscode-languageclient rejects with a string or an Error whose
/// text holds Node's `spawn <program> ENOENT`. The extension reads `jsonvet.path` only when it
/// activates, so a new value takes a window reload.
export function missingProgramMessage(error: unknown, program: string): string | undefined {
  if (!String(error).includes("ENOENT")) {
    return undefined;
  }
  return `jsonvet was not found (tried "${program}"). Install it with \`uv tool install jsonvet\`, or set jsonvet.path to the program, then reload the window.`;
}

/// The error message for a `jsonvet` that runs but is older than 3.4.0, the first release with
/// `jsonvet lsp`, from its `--version` output; undefined for a newer or unreadable version. An
/// older jsonvet reads `lsp` as a file name and exits 1, which the client only reports as a
/// connection that got disposed.
export function oldProgramMessage(versionOutput: string, program: string): string | undefined {
  const match = /^jsonvet (\d+)\.(\d+)\.\d+/m.exec(versionOutput);
  if (!match) {
    return undefined;
  }
  const [major, minor] = [Number(match[1]), Number(match[2])];
  if (major > 3 || (major === 3 && minor >= 4)) {
    return undefined;
  }
  const version = match[0].slice("jsonvet ".length);
  return `jsonvet ${version} (tried "${program}") has no language server, which came in 3.4.0. Upgrade it with \`uv tool upgrade jsonvet\`, or set jsonvet.path to a newer one, then reload the window.`;
}
