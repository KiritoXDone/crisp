"use strict";

const assert = require("node:assert/strict");
const test = require("node:test");
const { activate } = require("./extension");
const manifest = require("./package.json");

const binding = manifest.contributes.keybindings[0];
const filename = "crisp-0123456789abcdef0123456789abcdef.png";
const png = "/tmp/crisp-paste-501/" + filename;

function setup() {
  const sent = [];
  const terminal = { sendText: (...args) => sent.push(args) };
  const window = { state: { focused: true }, activeTerminal: terminal };
  let paste;
  const api = activate({ subscriptions: [] }, {
    window,
    commands: {
      registerCommand(id, fn) {
        assert.equal(id, binding.command);
        paste = fn;
      },
      executeCommand() {},
    },
    Disposable: class { constructor(fn) { this.dispose = fn; } },
  });
  return { api, paste, sent, window };
}

test("only a focused gesture can request a path, with no automatic Enter", () => {
  const { api, paste, sent, window } = setup();
  assert.equal(binding.when, "terminalFocus && crisp.pathProvider");
  assert.equal(manifest.contributes.commands[0].enablement, binding.when);
  assert.equal(paste(binding.args), false);
  let calls = 0;
  const provider = api.registerPathProvider(() => { calls++; return png; });
  assert.equal(paste(), false);
  assert.equal(paste({ terminalFocus: false }), false);
  window.state.focused = false;
  assert.equal(paste(binding.args), false);
  window.state.focused = true;
  assert.equal(calls, 0);
  assert.equal(paste(binding.args), true);
  provider.dispose();
  assert.equal(paste(binding.args), false);
  assert.equal(calls, 1);
  assert.deepEqual(sent, [[png, false]]);
});

test("invalid paths, lost ownership and terminal switches fail closed", () => {
  const { api, paste, sent, window } = setup();
  let path;
  api.registerPathProvider(() => path);
  for (path of [undefined, "/tmp/file.png", "relative/" + filename, png + "\n", "/tmp/.." + png, "/$HOME" + png]) {
    assert.equal(paste(binding.args), false);
  }
  path = "C:\\Users\\测试 One\\crisp-paste\\" + filename;
  assert.equal(paste(binding.args), true);
  assert.deepEqual(sent, [[path, false]]);
  const other = setup();
  other.api.registerPathProvider(() => { other.window.activeTerminal = undefined; return png; });
  assert.equal(other.paste(binding.args), false);
  assert.deepEqual(other.sent, []);
  window.activeTerminal = undefined;
  assert.equal(paste(binding.args), false);
});
