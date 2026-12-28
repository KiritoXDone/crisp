# Crisp for VS Code and Cursor

This optional extension runs the local Crisp executable from the UI extension host. It uses Node built-ins, opens no listener and never reads or rewrites the clipboard.

## Setup

Start the Crisp agent. Put `crisp` on the editor's `PATH` or set `crisp.binaryPath` in machine settings to the absolute executable path, without arguments. For example, on macOS you can use the following setting if Crisp is installed there.

```json
{ "crisp.binaryPath": "/Applications/Crisp.app/Contents/MacOS/crisp" }
```

If the agent uses a custom `CRISP_RUNTIME_DIR`, launch the editor with that same environment variable. The extension passes it through to each child process. The executable and screenshot must be accessible on the local machine. Remote terminals may use a different filesystem.

## Commands

| Command | How to run it | Local CLI |
| --- | --- | --- |
| `crisp.pasteScreenshotPath` | **Cmd+Option+Shift+V** on macOS or **Ctrl+Alt+Shift+V** elsewhere, in the focused terminal | `crisp clip path --json` |
| `crisp.captureRegion` | **Crisp: Capture Region** in the Command Palette | `crisp capture --live --mode region` |
| `crisp.openClipboardHistory` | **Crisp: Open Clipboard History** in the Command Palette | `crisp history` |

**Paste requires a CLI with the current-screenshot JSON command.** Builds that only accept `crisp clip path ID` cannot provide this operation. The extension reports a failure and leaves the terminal unchanged. It never picks the newest history item as a fallback.

The CLI must verify ownership of the current clipboard generation and the intended IDE, then return one JSON object on stdout, for example `{"path":"/tmp/crisp-paste-501/crisp-0123456789abcdef0123456789abcdef.png"}`. It should fail if ownership is uncertain. Optional `ok` and `owned` fields must be true when present. Each lookup has a five-second timeout and a 64 KiB output limit. Failures never display command output or paths in notifications.

The path must be absolute, end in `.png` and point to an existing local regular file. The extension rejects symlink files, parent traversal, network paths, control characters and shell operators. It inserts the path verbatim with [`terminal.sendText(path, false)`](https://code.visualstudio.com/api/references/vscode-api#Terminal). It never presses Enter. Quote paths containing spaces as needed in your shell.

## Terminal focus and optional adapters

Keep both the [`terminalFocus` condition](https://code.visualstudio.com/api/references/when-clause-contexts) and `"args": { "terminalFocus": true }` when remapping the shortcut. Paste is hidden from the Command Palette. A focused window and a terminal are required. Switching windows, active editors or terminals during a lookup invalidates its result, as does starting a newer lookup.

The keybinding checks focus at dispatch. [`activeTerminal`](https://code.visualstudio.com/api/references/vscode-api#window) can remember a previously focused terminal. Programmatic callers can supply their own arguments, so the CLI or adapter must independently verify ownership and focus. No path or authorization is cached.

A trusted local adapter can still call the exported `registerPathProvider` with a synchronous function returning a verified path or `undefined`. Registered adapters take precedence over the CLI and retain the private `crisp-paste[-uid]/crisp-<32 lowercase hex digits>.png` naming requirement. Dispose the registration on disconnect. Existing `crisp.pasteTerminalPath` bindings work while an adapter is registered.

## Verification

Run `node --test extensions/vscode/extension.test.js` from the repository root. The tests use a stub editor host, temporary files and a real child process implementing the CLI contract. To check interactively, open this directory in an Extension Development Host, run both palette commands, and try the shortcut in a terminal, editor and chat. Only the focused terminal should receive a path, with the command line left unsubmitted.
