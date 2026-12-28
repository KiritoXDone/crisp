# Crisp Terminal Paste

This optional VS Code / Cursor extension inserts a screenshot path into the focused integrated terminal with `terminal.sendText(path, false)`. It leaves the command line unsubmitted and never reads or replaces clipboard content.

## Local bridge

A trusted local adapter activates `crisp.crisp-terminal` and calls the exported `registerPathProvider` once. It supplies a synchronous function returning an absolute Crisp PNG path for the current, verified clipboard generation, or `undefined` if ownership or focus is uncertain. Dispose the registration on disconnect. The skeleton has no native transport or external listener. Without a provider the shortcut stays disabled.

```js
const bridge = await vscode.extensions.getExtension("crisp.crisp-terminal").activate();
context.subscriptions.push(
  bridge.registerPathProvider(() => agent.currentOwnedPngPath())
);
```

Here `agent` stands for the integrating local adapter. On the Rust side, call `SmartPasteCoordinator::bridge_path` with the exact ownership token and freshly confirmed IDE identity. Do not cache a past ownership decision or return a promise.

The path must end in `crisp-paste[-uid]/crisp-<32 lowercase hex digits>.png`. Windows drive paths and WSL paths are supported. Shell operators and control characters are rejected. The path is sent verbatim, so quote it in the shell when needed.

## Focus and testing

Use **Cmd+Option+Shift+V** on macOS or **Ctrl+Alt+Shift+V** elsewhere. Keep the [terminalFocus when clause](https://code.visualstudio.com/api/references/when-clause-contexts) on any remapped binding. VS Code evaluates it for the gesture and passes the one-shot focus signal to `crisp.pasteTerminalPath`. The handler also checks the focused window and target terminal before sending. [VS Code's activeTerminal](https://code.visualstudio.com/api/references/vscode-api#window) can still identify the last terminal while an editor or chat has focus.

Use the keybinding to dispatch this command. A programmatic caller could supply its own gesture arguments, so the local adapter must verify ownership and focus independently. No path or focus state is retained between commands.

Run `node --test extension.test.js` in this directory. The tests use a stub extension host. For an interactive check, open this directory in an Extension Development Host, register a local provider, and try the shortcut in a terminal, editor, and chat. Only the focused terminal should receive the path.
