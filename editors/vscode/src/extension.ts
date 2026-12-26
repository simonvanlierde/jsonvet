// A thin client for `jsonvet lsp`: the server does the checking, fixing and formatting.

import { execFile } from "node:child_process";
import { existsSync } from "node:fs";
import { join } from "node:path";
import { ConfigurationTarget, commands, type ExtensionContext, extensions, window, workspace } from "vscode";
import { LanguageClient, type ServerOptions } from "vscode-languageclient/node";
import {
  afterAnswer,
  languageIdOf,
  missingProgramMessage,
  oldProgramMessage,
  serverCommand,
  shouldAskAboutBuiltIn,
  withoutBuiltIn,
} from "./diagnostics.ts";

let client: LanguageClient | undefined;
let restarting: Promise<void> | undefined;

/// Whether VS Code's own JSON validation reports problems. The setting alone does not say: with the
/// built-in extension disabled or not shipped, nothing registers its default, and a value the user
/// set stays.
function builtInValidates(): boolean {
  return (
    extensions.getExtension("vscode.json-language-features") !== undefined &&
    workspace.getConfiguration("json").get<boolean>("validate.enable", true)
  );
}

export async function activate(context: ExtensionContext): Promise<void> {
  const bundled = join(context.extensionPath, "bin", process.platform === "win32" ? "jsonvet.exe" : "jsonvet");
  const command = serverCommand(
    workspace.getConfiguration("jsonvet").get<string>("path"),
    existsSync(bundled) ? bundled : undefined,
  );
  // The server takes its config search's stop folders from the workspace folders, not from its
  // working directory.
  const server: ServerOptions = { command, args: ["lsp"] };
  // Files only: jsonvet picks the dialect and settings by the file's path.
  const documentSelector = ["json", "jsonc", "jwcc", "json5", "jsonl"].map((language) => ({
    scheme: "file",
    language,
  }));
  let started = false;
  let settingsChanged = false;
  const active = new LanguageClient("jsonvet", "jsonvet", server, {
    // No `synchronize`: the server registers its own watchers for the settings files.
    documentSelector,
    initializationOptions: () => {
      settingsChanged = false;
      const maxProblems = workspace.getConfiguration("jsonvet").get<number>("maxProblems", 0);
      return { maxProblems: Number.isSafeInteger(maxProblems) && maxProblems > 0 ? maxProblems : 0 };
    },
    middleware: {
      handleDiagnostics(uri, diagnostics, next) {
        next(uri, withoutBuiltIn(languageIdOf(workspace.textDocuments, uri), builtInValidates(), diagnostics));
      },
    },
  });
  client = active;
  const refreshSettings = () => {
    if (!started || restarting || !settingsChanged || client !== active) {
      return;
    }
    restarting = (async () => {
      try {
        // Each initialization picks up changes that arrived before its options were sent.
        while (settingsChanged && client === active) {
          await active.restart();
        }
      } catch (error) {
        active.error("Could not restart jsonvet", error);
      } finally {
        restarting = undefined;
      }
    })();
  };
  context.subscriptions.push(
    // Enabling the built-in extension fires this too, as it registers the setting's default.
    workspace.onDidChangeConfiguration((change) => {
      if (change.affectsConfiguration("json.validate.enable") || change.affectsConfiguration("jsonvet.maxProblems")) {
        settingsChanged = true;
        refreshSettings();
      }
    }),
  );
  try {
    await active.start();
  } catch (error) {
    const message = missingProgramMessage(error, command) ?? oldProgramMessage(await versionOf(command), command);
    if (!message) {
      throw error;
    }
    client = undefined;
    // Marks the client disposed, which also stops its restarts. Its stop rejects, as the server
    // never ran, and there is nothing else to clean up.
    active.dispose().catch(() => undefined);
    // Not awaited: activation should not wait for an answer.
    void window.showErrorMessage(message, "Open setting").then((choice) => {
      if (choice) {
        void commands.executeCommand("workbench.action.openSettings", "jsonvet.path");
      }
    });
    return;
  }
  started = true;
  refreshSettings();
  // Not awaited: the question waits for an answer, and activation should not.
  void askAboutBuiltInValidation(context);
}

/// What `program --version` prints, or "" when it cannot be run within 5 s.
function versionOf(program: string): Promise<string> {
  return new Promise((resolve) => {
    execFile(program, ["--version"], { timeout: 5000 }, (error, stdout) => resolve(error ? "" : stdout));
  });
}

export async function deactivate(): Promise<void> {
  const active = client;
  client = undefined;
  await restarting;
  await active?.stop();
}

// While VS Code's own JSON validation is on, jsonvet leaves syntax errors and duplicate keys in
// JSON and JSONC files to it. Ask once per workspace whether to turn it off instead, which also
// turns off its SchemaStore schema checks. Without a folder open there is no workspace to set it
// in. Closing the message without a choice asks again next time.
async function askAboutBuiltInValidation(context: ExtensionContext): Promise<void> {
  const asked = "askedAboutBuiltInValidation";
  const answered = Boolean(context.workspaceState.get(asked));
  if (!shouldAskAboutBuiltIn(Boolean(workspace.workspaceFolders), builtInValidates(), answered)) {
    return;
  }
  const turnOff = "Turn it off";
  const choice = await window.showInformationMessage(
    "VS Code's JSON validation reports syntax errors and duplicate keys, so jsonvet leaves those to it. " +
      "Turn it off for this workspace to see jsonvet's instead? That also turns off its checks of " +
      "schemas from SchemaStore, which jsonvet does not fetch.",
    turnOff,
    "Keep it",
  );
  const { remember, disable } = afterAnswer(choice, turnOff);
  if (!remember) {
    return;
  }
  await context.workspaceState.update(asked, true);
  if (disable) {
    await workspace.getConfiguration("json").update("validate.enable", false, ConfigurationTarget.Workspace);
  }
}
