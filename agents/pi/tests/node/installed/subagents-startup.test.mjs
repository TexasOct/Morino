// Actual SDK + unchanged stock producer, isolated offline fixtures only.
import test from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import { join } from "node:path";
import { homedir } from "node:os";
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";
import { createHash, randomBytes } from "node:crypto";
import { cleanup } from "../../support/ownership.mjs";

const installed = process.env.PI_SUBAGENTS_CURRENT_ROOT ?? join(homedir(), ".pi/agent/npm/node_modules/pi-subagents");
const sdk = process.env.MORINO_PI_SDK_PATH ?? join(homedir(), ".pi/agent/install/releases/1.4.0/node_modules/@earendil-works/pi-coding-agent");
const prerequisites = [join(installed, "package.json"), join(installed, "bundle/index.js"), join(sdk, "dist/index.js")];
const missing = prerequisites.filter(path => !fs.existsSync(path));
const reason = process.platform !== "darwin" ? "identity-checked process cleanup currently requires macOS"
  : missing.length ? `installed public observer prerequisites unavailable: ${missing.join(", ")}` : undefined;
if (process.env.MORINO_REQUIRE_PUBLIC_OBSERVER === "1") assert.equal(reason, undefined, reason);
const digest = path => createHash("sha256").update(fs.readFileSync(path)).digest("hex");
function inventory(directory) {
  return fs.readdirSync(directory, { withFileTypes: true }).flatMap(entry => {
    if (entry.name === "node_modules" || entry.name.startsWith(".morino-")) return [];
    const path = join(directory, entry.name);
    return entry.isDirectory() ? inventory(path) : entry.isFile() ? [[path, digest(path)]] : [];
  });
}
const support = name => fileURLToPath(new URL(`../../support/${name}`, import.meta.url));
async function runFixture(runner, options, deadline, timedOut) {
  const child = spawn(process.execPath, [runner], options);
  let stdout = "", stderr = "", failure, timeoutCleanup;
  child.stdout.on("data", bytes => { if (stdout.length < 1024 * 1024) stdout += bytes.toString(); else failure ??= new Error("fixture stdout exceeded bound"); });
  child.stderr.on("data", bytes => { if (stderr.length < 1024 * 1024) stderr += bytes.toString(); else failure ??= new Error("fixture stderr exceeded bound"); });
  return new Promise(resolve => {
    const timeout = setTimeout(() => {
      failure ??= new Error("fixture safety deadline");
      timeoutCleanup = Promise.resolve().then(() => timedOut(child.pid)).catch(error => { failure = new AggregateError([failure, error], "fixture deadline cleanup failed"); });
      timeoutCleanup.then(() => resolve({ pid: child.pid, error: failure, stdout, stderr }));
    }, Math.max(1, deadline - Date.now()));
    child.once("error", error => { clearTimeout(timeout); resolve({ pid: child.pid, error, stdout, stderr }); });
    child.once("close", (status, signal) => {
      clearTimeout(timeout);
      Promise.resolve(timeoutCleanup).then(() => resolve({ pid: child.pid, status, signal, error: failure, stdout, stderr }));
    });
  });
}
const assetNames = ["app-bridge.mjs", "liveness.mjs", "morino-tools.mjs", "subagents_bridge.mjs", "subagents-registration.mjs", "observer-parent.mjs", "observer-child.mjs"];

for (const scenario of ["foreground", "detached", "nested"]) {
  test(`public observer accepts real stock ${scenario} sessions without inferred execution authority`, { skip: reason, timeout: 45000 }, async () => {
    // Short private Unix-socket paths. Never use the caller's HOME, credentials,
    // settings, Node options or ambient package/extension discovery.
    const root = fs.realpathSync(fs.mkdtempSync("/tmp/morino-public-"));
    const processes = join(root, "processes"), privateDir = join(root, "assets");
    for (const directory of [processes, privateDir, join(root, "tmp"), join(root, "agents")]) fs.mkdirSync(directory, { mode: 0o700 });
    for (const name of assetNames) fs.copyFileSync(new URL(`../../../assets/${name}`, import.meta.url), join(privateDir, name));
    const provider = support("public-observer-provider.mjs"), runner = support("public-observer-session.mjs");
    const sources = [...assetNames.map(name => join(privateDir, name)), provider, runner,
      support("ownership.mjs"), support("network-guard.mjs"), support("lifecycle.mjs")].map(path => [path, digest(path)]);
    const before = inventory(installed);
    const report = join(root, "acceptance.json"), configPath = join(root, "config.json");
    const deadline = Date.now() + 25000, cleanupDeadline = deadline + 10000;
    fs.writeFileSync(configPath, JSON.stringify({ sdk, installed, root, provider, bridge: join(privateDir, "app-bridge.mjs"), scenario, deadline, report }), { mode: 0o600 });
    const extensions = [provider, join(installed, "bundle/index.js")];
    for (const [name, model, tools, paths] of [
      ["observer-child", "child", scenario === "nested" ? "subagent" : "", scenario === "nested" ? extensions : [provider]],
      ["observer-grandchild", "grandchild", "", [provider]],
    ]) {
      fs.writeFileSync(join(root, "agents", `${name}.md`), `---\nname: ${name}\ndescription: Offline public observer fixture\nmodel: observer-fixture/${model}\ntools: ${tools}\nextensions:\n${paths.map(path => `  - ${JSON.stringify(path)}`).join("\n")}\nacceptance: { level: none, reason: offline observer fixture }\n---\nUse only the deterministic fixture provider.\n`, { mode: 0o600 });
    }
    const secret = randomBytes(32).toString("hex");
    let result, failure;
    try {
      result = await runFixture(runner, { cwd: root, stdio: ["ignore", "pipe", "pipe"],
        env: { PATH: process.env.PATH, HOME: root, TMPDIR: join(root, "tmp"), TMP: join(root, "tmp"), TEMP: join(root, "tmp"),
          PI_CODING_AGENT_DIR: root, MORINO_PI_SDK_PATH: sdk, PI_SUBAGENTS_PI_CODING_AGENT_PACKAGE_ROOT: sdk,
          MORINO_OBSERVER_FIXTURE_CONFIG: configPath, MORINO_FIXTURE_ROOT: root, MORINO_OWNERSHIP_DIR: processes,
          MORINO_OWNERSHIP_SECRET: secret, MORINO_CAPTURE_DEADLINE: String(cleanupDeadline),
          NODE_OPTIONS: `--import=${support("network-guard.mjs")}` } }, deadline,
          rootPid => cleanup({ directory: processes, secret, rootPid, deadline: cleanupDeadline, receipt: join(root, "timeout-cleanup.json") }));
      assert.equal(result.error, undefined, `${result.error}\n${result.stderr}`);
      assert.equal(result.status, 0, `${result.error ?? ""}\n${result.stderr}\n${result.stdout}`);
      assert.match(result.stdout, new RegExp(`MORINO_PUBLIC_OBSERVER:${scenario}:ok`));
      assert.equal(JSON.parse(fs.readFileSync(report)).passed, true);
    } catch (error) { failure = error; }
    // Independent bounded cleanup, including timeout/failure. Authenticated
    // ancestry + birth/cwd/argv/executable checks never degrade to PID-only kill.
    const released = await cleanup({ directory: processes, secret, rootPid: result?.pid,
      deadline: cleanupDeadline, receipt: join(root, "cleanup.json") });
    try {
      assert.deepEqual(released.errors, [], "no unknown or unowned process cleanup");
      assert.deepEqual(released.live, []);
      assert.deepEqual(released.unknown, []);
      for (const [path, hash] of sources) assert.equal(digest(path), hash, "executed fixture/asset bytes unchanged");
      assert.deepEqual(inventory(installed), before, "global stock package bytes unchanged");
    } catch (error) { failure ??= error; }
    if (failure) {
      console.error(`Public observer failure artifacts retained: ${root}`);
      throw failure;
    }
    fs.rmSync(root, { recursive: true, force: true });
  });
}
