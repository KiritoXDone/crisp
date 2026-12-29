"use strict";

const assert = require("node:assert/strict");
const { mkdir, mkdtemp, rm, symlink, writeFile } = require("node:fs/promises");
const { tmpdir } = require("node:os");
const { join } = require("node:path");
const test = require("node:test");
const { activate, CliPathProvider } = require("./extension");
const manifest = require("./package.json");

const binding = manifest.contributes.keybindings[0];
const filename = "crisp-0123456789abcdef0123456789abcdef.png";

async function fixture(t) {
  const dir = await mkdtemp(join(tmpdir(), "crisp bridge-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const store = join(dir, "测试 One", "crisp-paste-501");
  await mkdir(store, { recursive: true });
  const png = join(store, filename);
  await writeFile(png, Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]));
  return { dir, png };
}

function setup(execute, binaryPath) {
  const sent = [], errors = [], contexts = [], handlers = new Map();
  class Disposable {
    constructor(fn) { this.dispose = fn; }
  }
  const events = {};
  function event(key) {
    return (fn) => {
      events[key] = fn;
      return new Disposable(() => { delete events[key]; });
    };
  }
  const window = {
    state: { focused: true },
    activeTerminal: { sendText: (...args) => sent.push(args) },
    showErrorMessage: (message) => errors.push(message),
    onDidChangeWindowState: event("window"),
    onDidChangeActiveTerminal: event("terminal"),
    onDidCloseTerminal: event("close"),
    onDidChangeActiveTextEditor: event("editor"),
  };
  const context = { subscriptions: [] };
  const config = { binaryPath };
  const api = activate(context, {
    window,
    commands: {
      registerCommand(id, fn) {
        assert.ok(!handlers.has(id));
        handlers.set(id, fn);
        return new Disposable(() => handlers.delete(id));
      },
      executeCommand(...args) { contexts.push(args); },
    },
    workspace: {
      getConfiguration(section) {
        assert.equal(section, "crisp");
        return { get: (key, fallback) => config[key] ?? fallback };
      },
    },
    Disposable,
  }, execute);
  return {
    api, config, context, contexts, errors, events, handlers, sent, window,
    paste: handlers.get(binding.command),
  };
}

test("a real CLI child receives clip path --json and the inherited runtime directory", async (t) => {
  const { dir, png } = await fixture(t);
  // Use Node as a portable executable. Its first argument selects this fixture
  // script, so no command shell, platform-specific wrapper or npm module is needed.
  await writeFile(join(dir, "clip"), [
    'const assert = require("node:assert/strict");',
    'assert.deepEqual(process.argv.slice(2), ["path", "--json"]);',
    'assert.equal(process.env.CRISP_RUNTIME_DIR, ' + JSON.stringify(dir) + ');',
    'console.log(JSON.stringify({ path: ' + JSON.stringify(png) + ', owned: true }));',
  ].join("\n"));
  const cwd = process.cwd();
  const runtime = process.env.CRISP_RUNTIME_DIR;
  try {
    process.chdir(dir);
    process.env.CRISP_RUNTIME_DIR = dir;
    const { paste, sent, errors } = setup(undefined, process.execPath);
    assert.equal(await paste(binding.args), true);
    assert.deepEqual(sent, [[png, false]]);
    assert.deepEqual(errors, []);
    await writeFile(join(dir, "clip"), 'process.exit(1)');
    assert.equal(await paste(binding.args), false);
    assert.equal(errors.length, 1);
    assert.deepEqual(sent, [[png, false]]);
  } finally {
    process.chdir(cwd);
    if (runtime === undefined) delete process.env.CRISP_RUNTIME_DIR;
    else process.env.CRISP_RUNTIME_DIR = runtime;
  }
});

test("only a focused terminal gesture can start a lookup", async (t) => {
  const { png } = await fixture(t);
  const calls = [];
  const { window, paste, sent } = setup(async (...args) => {
    calls.push(args);
    return { stdout: JSON.stringify({ path: png }) };
  });
  assert.equal(binding.command, "crisp.pasteScreenshotPath");
  assert.equal(binding.when, "terminalFocus");
  assert.equal(manifest.contributes.commands.find(c => c.command === binding.command).enablement, binding.when);
  for (const gesture of [undefined, {}, { terminalFocus: false }, { terminalFocus: "true" }]) {
    assert.equal(await paste(gesture), false);
  }
  window.state.focused = false;
  assert.equal(await paste(binding.args), false);
  window.state.focused = true;
  const terminal = window.activeTerminal;
  window.activeTerminal = undefined;
  assert.equal(await paste(binding.args), false);
  assert.deepEqual(calls, []);
  window.activeTerminal = terminal;
  assert.equal(await paste(binding.args), true);
  assert.deepEqual(sent, [[png, false]]);
  assert.equal(calls.length, 1);
  const [binary, args, options] = calls[0];
  assert.equal(binary, "crisp");
  assert.deepEqual(args, ["clip", "path", "--json"]);
  assert.equal(options.shell, false);
  assert.equal(options.env, process.env);
  assert.ok(options.timeout > 0 && options.maxBuffer <= 65536);
});

test("focus changes and overlapping requests invalidate pending replies", async (t) => {
  const { png } = await fixture(t);
  const result = { stdout: JSON.stringify({ path: png }) };
  for (const change of [
    ({ window }) => { window.activeTerminal = { sendText: assert.fail }; },
    ({ window }) => { window.state.focused = false; },
    ({ events }) => events.editor(),
    ({ events }) => events.terminal(),
    ({ events }) => events.window(),
    ({ events }) => events.close(),
    ({ window }) => { window.activeTerminal.exitStatus = { code: 0 }; },
    ({ window }) => { window.state.active = false; },
  ]) {
    const host = setup(async () => result);
    const pending = host.paste(binding.args);
    change(host);
    assert.equal(await pending, false);
    assert.deepEqual(host.sent, []);
    assert.deepEqual(host.errors, []);
  }
  const host = setup(async () => result);
  const stale = host.paste(binding.args);
  assert.equal(await host.paste(binding.args), true);
  assert.equal(await stale, false);
  assert.deepEqual(host.sent, [[png, false]]);
});

test("provider accepts local files and rejects unsafe, missing and non-file paths", async (t) => {
  const { dir, png } = await fixture(t);
  const folder = join(dir, "folder.png");
  await mkdir(folder);
  const wrongType = join(dir, "test.jpg");
  await writeFile(wrongType, "");
  const paths = [undefined, null, 123, "relative.png", join(dir, "missing.png"), folder,
    wrongType, png + "\n", png + "\r", png + "\x1b[0m.png", png + "\u0085.png",
    png + "\0.png", png.replace(filename, "../crisp-paste-501/" + filename),
    "//example.invalid/file.png", "\\\\server\\file.png"];
  if (process.platform !== "win32") {
    const link = join(dir, "link.png");
    await symlink(png, link);
    paths.push(link);
    for (const file of ["a\nb.png", "a;whoami.png", "a$(id).png", "a|b.png", "a\u202eb.png"]) {
      const path = join(dir, file);
      await writeFile(path, "");
      paths.push(path);
    }
  }
  let response;
  const provider = new CliPathProvider("crisp", async () => ({ stdout: JSON.stringify(response) }));
  for (response of [...paths.map(path => ({ path })), { path: png, ok: false },
    { path: png, owned: false }, {}, png, null]) {
    assert.equal(await provider.providePath(), undefined);
  }
  response = { path: png, ok: true };
  assert.equal(await provider.providePath(), png);
  const shortDir = join(dir, "RUNNER~1");
  await mkdir(shortDir);
  const shortPng = join(shortDir, filename);
  await writeFile(shortPng, Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]));
  response = { path: shortPng, ok: true };
  assert.equal(await provider.providePath(), shortPng);
  const tildePng = join(dir, "~leading.png");
  await writeFile(tildePng, "");
  response = { path: tildePng, ok: true };
  assert.equal(await provider.providePath(), undefined);
});

test("all commands use the configured local executable and fixed arguments", async () => {
  const calls = [];
  const host = setup(async (binary, args) => {
    calls.push([binary, args]);
    return { stdout: "" };
  }, process.execPath);
  const { commands, configuration } = manifest.contributes;
  assert.deepEqual([...host.handlers.keys()].sort(), commands.map(c => c.command).sort());
  assert.equal(configuration.properties["crisp.binaryPath"].scope, "machine");
  assert.equal(await host.handlers.get("crisp.captureRegion")(), true);
  host.config.binaryPath = "crisp";
  assert.equal(await host.handlers.get("crisp.openClipboardHistory")(), true);
  assert.deepEqual(calls, [[process.execPath, ["capture", "--live", "--mode", "region"]],
    ["crisp", ["history"]]]);
  host.config.binaryPath = "./untrusted";
  assert.equal(await host.handlers.get("crisp.captureRegion")(), false);
  assert.equal(calls.length, 2);
  assert.deepEqual(host.sent, []);
  for (const disposable of host.context.subscriptions) disposable.dispose();
  assert.equal(host.handlers.size, 0);
});

test("failures do not leak output or insert text", async () => {
  for (const execute of [
    async () => { throw new Error("PRIVATE stderr"); },
    async () => ({ stdout: "PRIVATE malformed JSON" }),
    async () => ({ stdout: JSON.stringify({ path: "PRIVATE.png" }) }),
  ]) {
    const host = setup(execute);
    assert.equal(await host.paste(binding.args), false);
    assert.equal(host.errors.length, 1);
    assert.doesNotMatch(host.errors[0], /PRIVATE/);
    assert.deepEqual(host.sent, []);
  }
  const host = setup(async () => { throw new Error("PRIVATE"); });
  assert.equal(await host.handlers.get("crisp.captureRegion")(), false);
  assert.equal(await host.handlers.get("crisp.openClipboardHistory")(), false);
  assert.equal(host.errors.length, 2);
  assert.doesNotMatch(host.errors.join(" "), /PRIVATE/);
});

test("registered adapters retain focus and naming guards and never fall back on denial", async (t) => {
  const { dir, png } = await fixture(t);
  let calls = 0, lookup = 0, path;
  const host = setup(async () => { calls++; });
  const legacy = host.handlers.get("crisp.pasteTerminalPath");
  assert.equal(await legacy(binding.args), false);
  const provider = host.api.registerPathProvider(() => { lookup++; return path; });
  assert.throws(() => host.api.registerPathProvider(() => png));
  assert.equal(await legacy(), false);
  assert.equal(lookup, 0);
  assert.equal(await host.paste(binding.args), false);
  path = join(dir, "other.png");
  await writeFile(path, "");
  assert.equal(await legacy(binding.args), false);
  path = png;
  assert.equal(await legacy(binding.args), true);
  const pending = host.paste(binding.args);
  provider.dispose();
  assert.equal(await pending, false);
  assert.equal(await legacy(binding.args), false);
  assert.equal(calls, 0);
  assert.deepEqual(host.sent, [[png, false]]);
  assert.deepEqual(host.contexts, [["setContext", "crisp.pathProvider", true],
    ["setContext", "crisp.pathProvider", false]]);
});

test("Windows validates the exact native file before returning its WSL rendering", async () => {
  const native = "C:\\Users\\李\\Crisp\\shot.png";
  const path = "/mnt/c/Users/李/Crisp/shot.png";
  const inspected = [];
  let response = { path, native_path: native };
  let link = false;
  const provider = new CliPathProvider("crisp", async () => ({ stdout: JSON.stringify(response) }),
    "win32", async (file) => {
      inspected.push(file);
      return { isFile: () => true, isSymbolicLink: () => link };
    });
  assert.equal(await provider.providePath(), path);
  assert.deepEqual(inspected, [native]);
  link = true;
  assert.equal(await provider.providePath(), undefined);
  link = false;
  for (response of [
    { path }, { path, native_path: null }, { path, native_path: "\\\\server\\share\\shot.png" },
    { path, native_path: "C:\\..\\shot.png" }, { path: path + "\n", native_path: native },
    { path: "/mnt/d/Users/李/Crisp/shot.png", native_path: native },
    { path: "/mnt/c/other.png", native_path: native },
  ]) {
    assert.equal(await provider.providePath(), undefined);
  }
  assert.deepEqual(inspected, [native, native]);
});
