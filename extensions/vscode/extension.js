"use strict";

const { execFile } = require("node:child_process");
const { lstat } = require("node:fs/promises");
const { isAbsolute, win32, posix } = require("node:path");
const { promisify } = require("node:util");

const runFile = promisify(execFile);

// The path is sent verbatim. Reject terminal controls, shell operators,
// traversal, network paths and drive-relative paths before touching the disk.
async function checkedPng(path, nativePath = path, platform = process.platform, statFile = lstat) {
  const windows = platform === "win32";
  const paths = windows ? win32 : posix;
  if (typeof nativePath !== "string" || !paths.isAbsolute(nativePath) || !/\.png$/i.test(nativePath)
      || /[^\p{L}\p{M}\p{N} ._:/\\~-]/u.test(nativePath) || /(?:^|[\s/\\])~/.test(nativePath)) return undefined;
  const local = windows ? nativePath.replaceAll("\\", "/") : nativePath;
  if (windows && !/^[A-Za-z]:\//.test(local)) return undefined;
  const suffix = windows ? local.slice(2) : local;
  if (suffix.startsWith("//") || /[:\\]/.test(suffix) || suffix.split("/").includes("..")) {
    return undefined;
  }
  // Only the deterministic WSL rendering of this exact native path may differ.
  if (path !== nativePath && (!windows || path !== "/mnt/" + local[0].toLowerCase() + suffix)) {
    return undefined;
  }
  const stat = await statFile(nativePath).catch(() => undefined);
  return stat?.isFile() && !stat.isSymbolicLink?.() ? path : undefined;
}

function adapterPath(provider) {
  const path = provider();
  // Keep the original private-store naming contract for registered adapters.
  if (typeof path === "string" &&
      /\/crisp-paste(?:-\d+)?\/crisp-[a-f0-9]{32}\.png$/.test(path.replaceAll("\\", "/"))) {
    return checkedPng(path);
  }
}

class CliPathProvider {
  constructor(binaryPath = "crisp", execute = runFile, platform = process.platform, statFile = lstat) {
    if (typeof binaryPath !== "string" || (binaryPath !== "crisp" && !isAbsolute(binaryPath))) {
      throw new Error("Expected crisp or an absolute executable path");
    }
    this.binaryPath = binaryPath;
    this.execute = execute;
    this.platform = platform;
    this.statFile = statFile;
  }

  async run(args, timeout = 65000) {
    const { stdout } = await this.execute(this.binaryPath, args, {
      env: process.env, // Includes CRISP_RUNTIME_DIR when set on the local host.
      shell: false,
      windowsHide: true,
      encoding: "utf8",
      timeout,
      maxBuffer: 64 * 1024,
    });
    return stdout;
  }

  async providePath() {
    const result = JSON.parse(await this.run(["clip", "path", "--json"], 5000));
    if (!result || typeof result !== "object" || ("ok" in result && result.ok !== true)
        || ("owned" in result && result.owned !== true)) return undefined;
    return checkedPng(result.path, "native_path" in result ? result.native_path : result.path,
      this.platform, this.statFile);
  }
}

function activate(context, vscode = require("vscode"), execute = runFile) {
  const { commands, window, workspace } = vscode;
  const cli = () => new CliPathProvider(
    workspace.getConfiguration("crisp").get("binaryPath", "crisp"), execute,
  );
  const register = (id, handler) => context.subscriptions.push(commands.registerCommand(id, handler));
  let adapter;
  let revision = 0;
  const invalidate = () => { revision++; };
  context.subscriptions.push(
    window.onDidChangeActiveTerminal(invalidate),
    window.onDidChangeActiveTextEditor(invalidate),
    window.onDidChangeWindowState(invalidate),
  );

  if (window.onDidCloseTerminal) {
    context.subscriptions.push(window.onDidCloseTerminal(invalidate));
  }

  // The binding supplies terminalFocus only for this gesture. activeTerminal
  // alone can still refer to the last terminal while an editor has focus.
  async function paste(gesture) {
    const terminal = window.activeTerminal;
    if (gesture?.terminalFocus !== true || !window.state.focused || window.state.active === false || !terminal || terminal.exitStatus) return false;
    const started = ++revision;
    const current = () => started === revision && window.state.focused
      && window.state.active !== false && window.activeTerminal === terminal && !terminal.exitStatus;
    try {
      const path = adapter ? await adapterPath(adapter) : await cli().providePath();
      if (!current()) return false;
      if (!path) {
        void window.showErrorMessage("Crisp did not return a safe, owned screenshot path.");
        return false;
      }
      terminal.sendText(path, false);
      return true;
    } catch {
      // Never echo CLI output, paths or clipboard data in an editor notification.
      if (current()) {
        void window.showErrorMessage("Crisp could not get the screenshot path. Check crisp.binaryPath and support for clip path --json.");
      }
      return false;
    }
  }

  function action(id, args, failure) {
    register(id, async () => {
      try {
        await cli().run(args);
        return true;
      } catch {
        void window.showErrorMessage(failure);
        return false;
      }
    });
  }

  register("crisp.pasteScreenshotPath", paste);
  register("crisp.pasteTerminalPath", (gesture) => adapter ? paste(gesture) : false);
  action("crisp.captureRegion", ["capture", "--live", "--mode", "region"], "Crisp could not capture a region.");
  action("crisp.openClipboardHistory", ["history"], "Crisp could not open clipboard history.");

  // Preserve the optional local adapter API. An adapter declining a request
  // must never cause a second lookup against a different clipboard generation.
  return {
    registerPathProvider(provider) {
      if (typeof provider !== "function" || adapter) {
        throw new Error("Expected one Crisp path provider");
      }
      invalidate();
      adapter = provider;
      void commands.executeCommand("setContext", "crisp.pathProvider", true);
      const registration = new vscode.Disposable(() => {
        invalidate();
        adapter = undefined;
        void commands.executeCommand("setContext", "crisp.pathProvider", false);
      });
      context.subscriptions.push(registration);
      return registration;
    },
  };
}

module.exports = { activate, CliPathProvider };
