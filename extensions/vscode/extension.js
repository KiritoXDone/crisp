"use strict";

// Accept only absolute, generated PNG paths. Never pass control sequences or
// shell operators to the terminal, even when a provider is misconfigured.
function isCrispPath(path) {
  if (typeof path !== "string" || /[^\p{L}\p{M}\p{N} ._:/\\-]/u.test(path)) return false;
  const normalized = path.replaceAll("\\", "/");
  return /^(?:[A-Za-z]:)?\/(?:[^/]+\/)*crisp-paste(?:-\d+)?\/crisp-[a-f0-9]{32}\.png$/.test(normalized)
    && !normalized.split("/").includes("..");
}

function activate(context, vscode = require("vscode")) {
  let providePath;
  const { commands, window } = vscode;

  // The keybinding resolves terminalFocus for this gesture. activeTerminal
  // alone can refer to the last terminal even while chat has keyboard focus.
  const paste = commands.registerCommand("crisp.pasteTerminalPath", (gesture) => {
    const terminal = window.activeTerminal;
    if (gesture?.terminalFocus !== true || !window.state.focused || !terminal || !providePath) {
      return false;
    }
    const path = providePath();
    if (!isCrispPath(path) || !window.state.focused || terminal !== window.activeTerminal) {
      return false;
    }
    terminal.sendText(path, false);
    return true;
  });
  context.subscriptions.push(paste);

  // A trusted local adapter supplies the current path synchronously, after
  // validating ownership. No cached focus bit or clipboard text fallback.
  return {
    registerPathProvider(provider) {
      if (typeof provider !== "function" || providePath) {
        throw new Error("Expected one Crisp path provider");
      }
      providePath = provider;
      void commands.executeCommand("setContext", "crisp.pathProvider", true);
      const registration = new vscode.Disposable(() => {
        providePath = undefined;
        void commands.executeCommand("setContext", "crisp.pathProvider", false);
      });
      context.subscriptions.push(registration);
      return registration;
    },
  };
}

module.exports = { activate };
