import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import http from 'node:http';
import { execFile, spawnSync } from 'node:child_process';
import { promisify } from 'node:util';
import test from 'node:test';

const source = fs.readFileSync(new URL('../../assets/offline-settings.mjs', import.meta.url), 'utf8');
const packageName = '@earendil-works/pi-coding-agent';
const binaryName = process.platform === 'win32' ? 'pi.cmd' : 'pi';

function fixture(t) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'octarium-sdk-'));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const home = path.join(root, 'home');
  const cwd = path.join(root, 'workspace');
  fs.mkdirSync(home);
  fs.mkdirSync(cwd);
  const history = path.join(root, 'session.jsonl');
  const contents = JSON.stringify({ type: 'session', id: 'fixture-session' }) + '\n';
  fs.writeFileSync(history, contents);
  const sentinel = path.join(root, 'launcher-executed');
  const write = (file, content) => {
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, content);
    return file;
  };
  const sdk = (directory, marker) => {
    write(path.join(directory, 'package.json'), JSON.stringify({ name: packageName, type: 'module', main: 'dist/core/session-manager.js' }));
    write(path.join(directory, 'dist/core/session-manager.js'),
      `export function migrateSessionEntries(entries) { entries.push({ marker: ${JSON.stringify(marker)} }); }`);
    return directory;
  };
  const managed = (install, marker, version = '1.0.2') => {
    write(path.join(install, 'current-version'), version + '\n');
    return sdk(path.join(install, 'releases', version, 'node_modules', packageName), marker);
  };
  const launcher = (file) => {
    write(file, `#!/bin/sh\nprintf executed > '${sentinel}'\nexit 99\n`);
    fs.chmodSync(file, 0o755);
    return file;
  };
  const run = (env = {}) => {
    const snapshot = (directory) => fs.readdirSync(directory, { withFileTypes: true })
      .flatMap((entry) => {
        const file = path.join(directory, entry.name);
        if (entry.isDirectory()) return snapshot(file);
        const stat = fs.lstatSync(file);
        return [[file, stat.mtimeMs, entry.isSymbolicLink()
          ? fs.readlinkSync(file) : fs.readFileSync(file).toString('base64')]];
      });
    const before = snapshot(root);
    const result = spawnSync(process.execPath,
      ['--input-type=module', '--eval', source, '--', '--history', history, 'fixture-session'],
      { cwd, env: { HOME: home, USERPROFILE: home, PATH: '', ...env }, encoding: 'utf8', timeout: 5000 });
    assert.ifError(result.error);
    assert.equal(fs.existsSync(sentinel), false, 'discovery executed a launcher');
    assert.equal(fs.readFileSync(history, 'utf8'), contents, 'helper wrote session history');
    assert.deepEqual(snapshot(root), before, 'helper changed fixture files or stores');
    return result;
  };
  const expect = (marker, env) => {
    const result = run(env);
    assert.equal(result.status, 0, result.stderr);
    assert.deepEqual(JSON.parse(result.stdout), { entries: [{ marker }] });
  };
  return { root, home, cwd, write, sdk, managed, launcher, run, expect,
    install: path.join(home, '.pi/agent/install') };
}

test('default home managed installation without a launcher', (t) => {
  const f = fixture(t);
  f.managed(f.install, 'home');
  f.expect('home');
});

test('custom managed root precedes default home', (t) => {
  const f = fixture(t);
  f.managed(f.install, 'home');
  const custom = path.join(f.root, 'custom/install');
  f.managed(custom, 'custom');
  f.expect('custom', { PI_MANAGED_INSTALL_ROOT: custom });
});

for (const symlink of [false, true]) {
  test(`${symlink ? 'symlinked' : 'direct'} PATH managed launcher precedes home and managed hint`, (t) => {
    const f = fixture(t);
    f.managed(f.install, 'home');
    const install = path.join(f.root, 'selected/install');
    f.managed(install, 'selected');
    let binary = f.launcher(path.join(f.root, 'selected/bin', binaryName));
    if (symlink) {
      const alias = path.join(f.root, 'aliases', binaryName);
      fs.mkdirSync(path.dirname(alias));
      fs.symlinkSync(binary, alias);
      binary = alias;
    }
    f.expect('selected', { PATH: path.dirname(binary), PI_MANAGED_INSTALL_ROOT: f.install });
  });
}

test('OCTARIUM_PI_PATH managed launcher precedes PATH installation', (t) => {
  const f = fixture(t);
  f.managed(f.install, 'home');
  f.managed(path.join(f.root, 'selected/install'), 'selected');
  const selected = f.launcher(path.join(f.root, 'selected/bin', binaryName));
  const other = f.launcher(path.join(f.home, '.pi/agent/bin', binaryName));
  f.expect('selected', { OCTARIUM_PI_PATH: selected, PATH: path.dirname(other) });
});

for (const symlink of [false, true]) {
  test(`${symlink ? 'npm symlink' : 'direct legacy'} package executable`, (t) => {
    const f = fixture(t);
    f.managed(f.install, 'home');
    f.sdk(path.join(f.cwd, 'node_modules', packageName), 'workspace');
    const sdk = f.sdk(path.join(f.root, 'legacy'), 'legacy');
    let binary = f.launcher(path.join(sdk, 'dist/cli.js'));
    if (symlink) {
      const alias = path.join(f.root, 'npm-bin', binaryName);
      fs.mkdirSync(path.dirname(alias));
      fs.symlinkSync(binary, alias);
      binary = alias;
    }
    f.expect('legacy', { OCTARIUM_PI_PATH: binary, PI_MANAGED_INSTALL_ROOT: f.install });
    if (symlink) f.expect('legacy', { PATH: path.dirname(binary), PI_MANAGED_INSTALL_ROOT: f.install });
  });
}

test('explicit SDK overrides retain priority', (t) => {
  const f = fixture(t);
  f.managed(f.install, 'home');
  const explicit = f.sdk(path.join(f.root, 'explicit'), 'explicit');
  const packageDir = f.sdk(path.join(f.root, 'package-dir'), 'package-dir');
  f.expect('explicit', { OCTARIUM_PI_SDK_PATH: explicit, PI_PACKAGE_DIR: packageDir });
  f.expect('package-dir', { PI_PACKAGE_DIR: packageDir });
});

for (const hint of ['OCTARIUM_PI_SDK_PATH', 'PI_PACKAGE_DIR']) {
  test(`invalid ${hint} fails despite valid home installation`, (t) => {
    const f = fixture(t);
    f.managed(f.install, 'home');
    const result = f.run({ [hint]: path.join(f.root, 'missing') });
    assert.equal(result.status, 1);
    assert.equal(result.stdout, '');
    assert.match(result.stderr, /ENOENT|Cannot locate installed Pi SDK/);
    const wrong = f.sdk(path.join(f.root, 'wrong-package'), 'wrong');
    f.write(path.join(wrong, 'package.json'), '{"name":"another-package","type":"module"}');
    const rejected = f.run({ [hint]: wrong });
    assert.equal(rejected.status, 1);
    assert.equal(rejected.stdout, '');
    assert.match(rejected.stderr, /Cannot locate installed Pi SDK/);
  });
}

test('workspace npm fallback imports migration module', (t) => {
  const f = fixture(t);
  f.sdk(path.join(f.cwd, 'node_modules', packageName), 'workspace');
  f.expect('workspace');
});

test('workspace npm installation precedes unrelated default home', (t) => {
  const f = fixture(t);
  f.managed(f.install, 'home');
  f.sdk(path.join(f.cwd, 'node_modules', packageName), 'workspace');
  f.expect('workspace');
  f.expect('home', { PI_MANAGED_INSTALL_ROOT: f.install });
});

test('active version is re-read on each invocation and accepts launcher-safe names', (t) => {
  const f = fixture(t);
  f.managed(f.install, 'first');
  f.expect('first');
  f.managed(f.install, 'second', '2.0.0_preview+build-1');
  f.expect('second');
});

const invalidCases = [
  ['missing version', null], ['empty version', ''], ['dot', '.'], ['parent', '..'],
  ['traversal', '../escape'], ['slash', 'a/b'], ['backslash', 'a\\b'],
  ['space', '1.0.2 '], ['embedded newline', '1.0\n2'], ['punctuation', '1:2'],
  ['tab', '1.0.2\t'], ['extra newline', '1.0.2\n\n'],
  ['missing release', '9.9.9'], ['malformed manifest', 'malformed'],
  ['wrong package name', 'wrong'], ['incomplete release', 'incomplete'],
];
for (const [name, version] of invalidCases) {
  test(`invalid automatic candidate: ${name}, with failure and npm fallback`, (t) => {
    const f = fixture(t);
    if (version !== null) f.write(path.join(f.install, 'current-version'), version);
    const candidate = path.join(f.install, 'releases', version ?? 'unused', 'node_modules', packageName);
    if (version !== null && !['9.9.9', 'malformed', 'wrong', 'incomplete'].includes(version)) {
      f.sdk(candidate, 'unsafe-version');
    }
    if (version === 'malformed') f.write(path.join(candidate, 'package.json'), '{');
    if (version === 'wrong') f.write(path.join(candidate, 'package.json'), '{"name":"another-package"}');
    if (version === 'incomplete') fs.mkdirSync(candidate, { recursive: true });
    // A different complete release must never be selected by scanning.
    f.sdk(path.join(f.install, 'releases', 'unselected', 'node_modules', packageName), 'unselected');
    const result = f.run();
    assert.equal(result.status, 1);
    assert.equal(result.stdout, '');
    assert.match(result.stderr, /Pi SDK is unavailable/);
    f.sdk(path.join(f.cwd, 'node_modules', packageName), 'fallback');
    f.expect('fallback');
  });
}

test('invalid selected launcher and managed hint fall back to valid home', (t) => {
  const f = fixture(t);
  f.managed(f.install, 'home');
  const binary = f.launcher(path.join(f.root, 'invalid/bin', binaryName));
  f.expect('home', { OCTARIUM_PI_PATH: binary, PATH: path.dirname(binary),
    PI_MANAGED_INSTALL_ROOT: path.join(f.root, 'missing'), PI_CODING_AGENT_DIR: path.join(f.root, 'config') });
});

// These exercise the installed SDK and real extension loading, rather than a
// replacement registry. Discovery fixtures above remain independent of Pi.
const installedSdk = process.env.OCTARIUM_PI_SDK_PATH;
const installedOptions = {
  skip: !installedSdk && 'Set OCTARIUM_PI_SDK_PATH to run installed-SDK catalog tests',
};

function catalogFixture(t, { oauthRefresh = false } = {}) {
  const f = fixture(t);
  const agent = path.join(f.home, '.pi/agent');
  const env = {
    HOME: f.home, USERPROFILE: f.home, PATH: path.dirname(process.execPath),
    PI_CODING_AGENT_DIR: agent, OCTARIUM_PI_SDK_PATH: installedSdk,
    XDG_CACHE_HOME: path.join(f.root, 'cache'),
    XDG_CONFIG_HOME: path.join(f.root, 'config'),
    XDG_DATA_HOME: path.join(f.root, 'data'),
    TMPDIR: path.join(f.root, 'tmp'), TMP: path.join(f.root, 'tmp'), TEMP: path.join(f.root, 'tmp'),
  };
  fs.mkdirSync(env.TMPDIR);
  const settings = { defaultProvider: 'fixture', defaultModel: 'extension-chat', defaultThinkingLevel: 'high' };
  const stores = [
    f.write(path.join(agent, 'settings.json'), JSON.stringify(settings)),
    f.write(path.join(agent, 'auth.json'), '{}'),
    f.write(path.join(agent, 'models.json'), '{"providers":{}}'),
    f.write(path.join(agent, 'models-store.json'), '{}'),
    f.write(path.join(agent, 'trust.json'), '{}'),
  ];
  const extension = (code, file = path.join(agent, 'extensions/catalog.ts')) => f.write(file, code);
  const capture = () => stores
    .filter(file => !oauthRefresh || file !== path.join(agent, 'auth.json'))
    .map(file => [fs.readFileSync(file, 'utf8'), fs.statSync(file).mtimeMs]);
  const verify = (result, before) => {
    assert.deepEqual(capture(), before,
      'catalog discovery changed settings, credentials, trust or model stores');
    assert.equal(fs.existsSync(path.join(agent, 'sessions')), false, 'catalog discovery created a session');
    return result;
  };
  const run = () => {
    const before = capture();
    const result = spawnSync(process.execPath, ['--input-type=module', '--eval', source], {
      cwd: f.cwd, env, encoding: 'utf8', timeout: 12000,
    });
    assert.ifError(result.error);
    return verify(result, before);
  };
  const runAsync = async () => {
    const before = capture();
    const result = await promisify(execFile)(process.execPath, ['--input-type=module', '--eval', source], {
      cwd: f.cwd, env, encoding: 'utf8', timeout: 12000,
    });
    return verify({ ...result, status: 0 }, before);
  };
  const catalog = () => {
    const result = run();
    assert.equal(result.status, 0, result.stderr);
    return JSON.parse(result.stdout);
  };
  return { ...f, agent, extension, run, runAsync, catalog, settings };
}

const providerExtension = `
export default async function(pi) {
  await Promise.resolve();
  pi.registerProvider('fixture', {
    api: 'openai-completions', baseUrl: 'http://127.0.0.1:1/v1', apiKey: 'fixture-only',
    models: [{ id: 'extension-chat', name: 'Extension Chat', reasoning: true,
      input: ['text', 'image'], contextWindow: 32000, maxTokens: 4096,
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 } }]
  });
  pi.registerVirtualModel({ provider: 'fixture-router', id: 'auto', name: 'Auto',
    thinkingLevels: ['low', 'high'],
    route() { throw new Error('Discovery must not send a prompt'); }
  });
}
`;

test('catalog includes async extension providers, virtual models and their capabilities', installedOptions, (t) => {
  const f = catalogFixture(t);
  f.extension(providerExtension);
  const data = f.catalog();
  assert.deepEqual(data.models.map(m => [m.provider, m.id]), [
    ['fixture', 'extension-chat'], ['fixture-router', 'auto'],
  ]);
  assert.deepEqual(data.models.find(m => m.provider === 'fixture').input, ['text', 'image']);
  assert.deepEqual(data.default, {
    model: { provider: 'fixture', modelId: 'extension-chat' }, thinking: 'high',
  });
  assert.deepEqual(data.capabilities.find(c => c.model.provider === 'fixture-router'), {
    model: { provider: 'fixture-router', modelId: 'auto' }, levels: ['low', 'high'],
    isVirtual: true, continuationThinking: 'high', defaultThinking: 'high',
  });
  assert(!JSON.stringify(data).includes('fixture-only'), 'credentials escaped the helper');
});

test('catalog loads providers from configured local Pi packages', installedOptions, (t) => {
  const f = catalogFixture(t);
  const pkg = path.join(f.root, 'provider-package');
  f.write(path.join(pkg, 'package.json'), JSON.stringify({
    name: 'fixture-provider-package', version: '1.0.0', pi: { extensions: ['./provider.ts'] },
  }));
  f.extension(providerExtension, path.join(pkg, 'provider.ts'));
  f.write(path.join(f.agent, 'settings.json'), JSON.stringify({ ...f.settings, packages: [pkg] }));
  assert(f.catalog().models.some(m => m.provider === 'fixture' && m.id === 'extension-chat'));
});

test('catalog discovers native CLI built-in provider models alongside provider plugins', installedOptions, async (t) => {
  const f = catalogFixture(t);
  f.extension(providerExtension);
  const requests = [];
  const server = http.createServer((request, response) => {
    requests.push([request.method, request.url]);
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({ data: [{ id: 'native-local-chat', status: { value: 'sleeping' } }] }));
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  t.after(() => new Promise(resolve => {
    server.closeAllConnections();
    server.close(resolve);
  }));
  f.write(path.join(f.agent, 'auth.json'), JSON.stringify({
    'llama.cpp': { type: 'api_key', env: { LLAMA_BASE_URL: `http://127.0.0.1:${server.address().port}` } },
  }));
  f.write(path.join(f.agent, 'settings.json'), JSON.stringify({
    ...f.settings, extensions: ['builtin:codemode', 'builtin:tool-search', 'builtin:mcp'],
  }));
  const data = JSON.parse((await f.runAsync()).stdout);
  assert(data.models.some(m => m.provider === 'llama.cpp' && m.id === 'native-local-chat'));
  assert(data.models.some(m => m.provider === 'fixture' && m.id === 'extension-chat'));
  assert.deepEqual(requests, [['GET', '/models']], 'native discovery sent an inference or model-load request');
});

for (const trusted of [false, true]) {
  test(`catalog ${trusted ? 'loads' : 'excludes'} project extensions when project trust is ${trusted}`, installedOptions, (t) => {
    const f = catalogFixture(t);
    f.extension(providerExtension, path.join(f.cwd, '.pi/extensions/provider.ts'));
    f.write(path.join(f.agent, 'trust.json'), JSON.stringify({ [fs.realpathSync(f.cwd)]: trusted }));
    if (!trusted) f.write(path.join(f.cwd, '.pi/settings.json'), '{ invalid untrusted settings');
    assert.equal(f.catalog().models.some(m => m.provider === 'fixture'), trusted);
  });
}

test('extension logging and live timers do not corrupt or stall the catalog response', installedOptions, (t) => {
  const f = catalogFixture(t);
  f.extension(providerExtension.replace('await Promise.resolve();', `
    console.log('extension diagnostic');
    process.stdout.write('extension stdout diagnostic\\n');
    setInterval(() => {}, 1000);
  `));
  const result = f.run();
  assert.equal(result.status, 0, result.stderr);
  assert(JSON.parse(result.stdout).models.some(m => m.provider === 'fixture'));
  assert.match(result.stderr, /extension diagnostic/);
  assert.match(result.stderr, /extension stdout diagnostic/);
});

test('extension loading failures report the extension instead of silently omitting its models', installedOptions, (t) => {
  const f = catalogFixture(t);
  f.extension(`export default function() {
    setInterval(() => {}, 1000);
    throw new Error('fixture extension discovery failed');
  }`);
  const result = f.run();
  assert.equal(result.status, 1);
  assert.equal(result.stdout, '');
  assert.match(result.stderr, /catalog\.ts.*fixture extension discovery failed/);
});

for (const discovery of ['factory', 'refreshModels']) {
  test(`catalog awaits live model discovery in ${discovery}`, installedOptions, async (t) => {
    const f = catalogFixture(t);
    const requests = [];
    const server = http.createServer((request, response) => {
      requests.push([request.method, request.url]);
      response.writeHead(200, { 'content-type': 'application/json' });
      response.end(JSON.stringify([{ id: 'remote-chat', name: 'Remote Chat', reasoning: false,
        input: ['text'], contextWindow: 16000, maxTokens: 2048,
        cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 } }]));
    });
    await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
    t.after(() => new Promise(resolve => {
      server.closeAllConnections();
      server.close(resolve);
    }));
    const baseUrl = `http://127.0.0.1:${server.address().port}`;
    const fetchModels = `await (await fetch(${JSON.stringify(baseUrl + '/models')})).json()`;
    f.extension(`export default async function(pi) {
      pi.registerProvider('fixture', {
        api: 'openai-completions', baseUrl: ${JSON.stringify(baseUrl)}, apiKey: 'fixture-only',
        ${discovery === 'factory' ? `models: ${fetchModels}` : `models: [],
          refreshModels: async ({ allowNetwork, signal }) => allowNetwork
            ? await (await fetch(${JSON.stringify(baseUrl + '/models')}, { signal })).json()
            : undefined`}
      });
    }`);
    const data = JSON.parse((await f.runAsync()).stdout);
    assert(data.models.some(m => m.provider === 'fixture' && m.id === 'remote-chat'));
    assert.equal(requests.length, 1, 'catalog discovery repeated a model request');
    assert.deepEqual(requests[0], ['GET', '/models'], 'discovery sent an inference request');
    assert.deepEqual(data.default, {
      model: { provider: 'fixture', modelId: 'remote-chat' }, thinking: 'off',
    });
  });
}

for (const fallback of [false, true]) {
  test(`failed provider refresh preserves other models ${fallback ? 'and its fallback' : 'without a fallback'}`, installedOptions, (t) => {
    const f = catalogFixture(t);
    f.extension(providerExtension);
    f.extension(`export default function(pi) {
      pi.registerProvider('unreachable', {
        api: 'openai-completions', baseUrl: 'http://127.0.0.1:1/v1', apiKey: 'fixture-only',
        models: ${fallback ? `[{ id: 'auto', name: 'Fallback Auto', reasoning: false,
          input: ['text'], contextWindow: 16000, maxTokens: 2048,
          cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 } }]` : '[]'},
        refreshModels: async ({ allowNetwork }) => {
          if (allowNetwork) throw new TypeError('fetch failed');
        }
      });
    }`, path.join(f.agent, 'extensions/unreachable.ts'));
    const result = f.run();
    assert.equal(result.status, 0, result.stderr);
    const data = JSON.parse(result.stdout);
    assert.deepEqual(data.models.filter(m => m.provider !== 'unreachable').map(m => [m.provider, m.id]), [
      ['fixture', 'extension-chat'], ['fixture-router', 'auto'],
    ]);
    assert.deepEqual(data.models.filter(m => m.provider === 'unreachable').map(m => m.id), fallback ? ['auto'] : []);
    assert.deepEqual(data.default, {
      model: { provider: 'fixture', modelId: 'extension-chat' }, thinking: 'high',
    });
    assert.deepEqual(data.capabilities.find(c => c.model.provider === 'fixture').levels,
      ['off', 'minimal', 'low', 'medium', 'high']);
    assert.match(result.stderr, /Could not discover Pi models for "unreachable": fetch failed/);
    assert(!result.stdout.includes('fetch failed'), 'provider diagnostic corrupted the typed catalog');
    assert(!result.stdout.includes('fixture-only'), 'credentials escaped the helper');
  });
}

test('live OAuth discovery preserves rotated credentials through the native auth store', installedOptions, (t) => {
  const f = catalogFixture(t, { oauthRefresh: true });
  const auth = path.join(f.agent, 'auth.json');
  const unrelated = { type: 'api_key', key: 'unrelated-fixture-key' };
  f.write(auth, JSON.stringify({ fixture: {
    type: 'oauth', access: 'expired-fixture-access', refresh: 'old-fixture-refresh', expires: 0,
  }, unrelated }));
  f.extension(`export default function(pi) {
    pi.registerProvider('fixture', {
      api: 'openai-completions', baseUrl: 'http://127.0.0.1:1/v1', models: [],
      oauth: {
        name: 'Fixture OAuth', login: async () => { throw new Error('Discovery must not log in'); },
        refreshToken: async () => ({ access: 'fresh-fixture-access', refresh: 'rotated-fixture-refresh', expires: 9999999999999 }),
        getApiKey: credential => credential.access,
      },
      refreshModels: async ({ allowNetwork, credential }) => {
        if (!allowNetwork) return;
        if (credential.access !== 'fresh-fixture-access') throw new Error('Expired credential reached discovery');
        return [{ id: 'oauth-chat', name: 'OAuth Chat', reasoning: false,
          input: ['text'], contextWindow: 16000, maxTokens: 2048,
          cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 } }];
      },
    });
  }`);
  const data = f.catalog();
  assert(data.models.some(m => m.provider === 'fixture' && m.id === 'oauth-chat'));
  assert.deepEqual(JSON.parse(fs.readFileSync(auth, 'utf8')), { fixture: {
    type: 'oauth', access: 'fresh-fixture-access', refresh: 'rotated-fixture-refresh', expires: 9999999999999,
  }, unrelated });
  assert(!JSON.stringify(data).includes('fixture-access'), 'OAuth credentials escaped the helper');
});

// Runtime identity probing never constructs settings, sessions or credentials.
function runtimeProbe(f, env) {
  return spawnSync(process.execPath,
    ['--input-type=module', '--eval', source, '--', '--runtime'],
    { cwd: f.cwd, env: { HOME: f.home, PATH: '', ...env }, encoding: 'utf8', timeout: 5000 });
}

test('runtime explicit CLI failure cannot fall back to valid home', (t) => {
  const f = fixture(t);
  f.managed(f.install, 'fallback');
  const binary = f.launcher(path.join(f.root, 'bad/bin/pi'));
  const result = runtimeProbe(f, { OCTARIUM_PI_PATH: binary });
  assert.equal(result.status, 1);
  assert.match(result.stderr, /ENOENT|Cannot locate/);
  assert.equal(fs.existsSync(path.join(f.root, 'launcher-executed')), false);
});

test('runtime rejects independently selected CLI and SDK installations', (t) => {
  const f = fixture(t);
  const sdk = f.sdk(path.join(f.root, 'selected sdk'), 'selected');
  const other = f.sdk(path.join(f.root, 'another sdk'), 'other');
  const binary = f.launcher(path.join(other, 'dist/cli.js'));
  const result = runtimeProbe(f, { OCTARIUM_PI_SDK_PATH: sdk, OCTARIUM_PI_PATH: binary });
  assert.equal(result.status, 1);
  assert.match(result.stderr, /different Pi installations/);
});

test('installed runtime probe reads bin metadata and dependency identity without state writes', installedOptions, (t) => {
  const f = fixture(t);
  const result = runtimeProbe(f, { OCTARIUM_PI_SDK_PATH: installedSdk });
  assert.equal(result.status, 0, result.stderr);
  const runtime = JSON.parse(result.stdout);
  const pkg = JSON.parse(fs.readFileSync(path.join(installedSdk, 'package.json'), 'utf8'));
  assert.equal(runtime.entrypoint, fs.realpathSync(path.join(installedSdk, pkg.bin.pi)));
  assert.equal(runtime.pi_version, pkg.version);
  assert.match(runtime.pi_ai_version, /^\d+\.\d+\.\d+/);
  assert.equal(runtime.node_version, process.versions.node);
  assert.deepEqual(fs.readdirSync(f.home), []);
});

test('runtime rejects incompatible Node engines and incomplete package metadata', installedOptions, (t) => {
  const f = fixture(t);
  const sdk = f.sdk(path.join(f.root, 'invalid runtime'), 'invalid');
  fs.symlinkSync(path.resolve(installedSdk, '../..'), path.join(sdk, 'node_modules'));
  const pkg = { name: packageName, version: '1.4.0', engines: { node: '>=999.0.0' } };
  const manifest = path.join(sdk, 'package.json');
  fs.writeFileSync(manifest, JSON.stringify(pkg));
  let result = runtimeProbe(f, { OCTARIUM_PI_SDK_PATH: sdk });
  assert.equal(result.status, 1);
  assert.match(result.stderr, /does not satisfy/);
  pkg.engines.node = '>=22.19.0';
  fs.writeFileSync(manifest, JSON.stringify(pkg));
  result = runtimeProbe(f, { OCTARIUM_PI_SDK_PATH: sdk });
  assert.equal(result.status, 1);
  assert.match(result.stderr, /bin.pi entrypoint/);
  pkg.dependencies = { '@earendil-works/pi-ai': '999.0.0' };
  fs.writeFileSync(manifest, JSON.stringify(pkg));
  result = runtimeProbe(f, { OCTARIUM_PI_SDK_PATH: sdk });
  assert.equal(result.status, 1);
  assert.match(result.stderr, /Incompatible @earendil-works\/pi-ai/);
});

// Use npm's SemVer library to exercise compatibility without an installed Pi SDK.
const bundledSemver = path.resolve(path.dirname(process.execPath), '../lib/node_modules/npm/node_modules/semver');
function fixtureSemver() {
  if (fs.existsSync(path.join(bundledSemver, 'package.json'))) return bundledSemver;
  // Package managers can install npm outside the Node executable's prefix.
  const npm = spawnSync('npm', ['root', '--global'], { encoding: 'utf8' });
  assert.equal(npm.status, 0, 'Pi compatibility fixtures require npm on PATH');
  const semver = path.join(npm.stdout.trim(), 'npm', 'node_modules', 'semver');
  assert.ok(fs.existsSync(path.join(semver, 'package.json')), `npm SemVer package missing at ${semver}`);
  return semver;
}
let testSemver;
function compatibleRuntime(t) {
  const f = fixture(t);
  const sdk = f.sdk(path.join(f.root, 'runtime'), 'runtime');
  const modules = path.join(sdk, 'node_modules');
  fs.mkdirSync(modules);
  fs.symlinkSync(testSemver ??= fixtureSemver(), path.join(modules, 'semver'));
  const pkg = { name: packageName, type: 'module', version: '1.4.0', engines: { node: '>=22.19.0' },
    bin: { pi: 'dist/cli.js' }, dependencies: { '@earendil-works/pi-ai': '^1.3.0' } };
  const manifest = () => f.write(path.join(sdk, 'package.json'), JSON.stringify(pkg));
  manifest();
  const functions = {
    'core/session-manager': ['migrateSessionEntries'],
    'core/agent-session-services': ['createAgentSessionServices'],
    'core/model-runtime': ['ModelRuntime'], 'core/settings-manager': ['SettingsManager'],
    'core/auth-storage': ['AuthStorage', 'ReadOnlyAuthStorage'],
    'core/models-store': ['InMemoryCodingAgentModelsStore'],
    'core/model-resolver': ['findInitialModel'], 'core/project-trust': ['resolveProjectTrusted'],
    'utils/paths': ['canonicalizePath', 'resolvePath'], 'config': ['getAgentDir'],
  };
  for (const [file, names] of Object.entries(functions))
    f.write(path.join(sdk, 'dist', file + '.js'), names.map(name => `export function ${name}() {}`).join('\n'));
  f.write(path.join(sdk, 'dist/extensions/index.js'), 'export const builtInExtensions = [];');
  f.write(path.join(sdk, 'dist/cli.js'), 'console.log("--mode <mode> text json rpc\\n--session-dir <dir>");');
  const ai = path.join(modules, '@earendil-works/pi-ai');
  f.write(path.join(ai, 'package.json'), JSON.stringify({ name: '@earendil-works/pi-ai', version: '1.3.1', type: 'module' }));
  f.write(path.join(ai, 'dist/models.js'), 'export function getSupportedThinkingLevels() {}\nexport function clampThinkingLevel() {}');
  return { ...f, sdk, pkg, manifest, probe: () => runtimeProbe(f, { OCTARIUM_PI_SDK_PATH: sdk }) };
}
for (const [version, accepted] of [
  ['1.1.0', false], ['1.2.0', false], ['1.2.0+build', false], ['1.2.0-rc.1', false],
  ['1.2.1', true], ['1.3.0-rc.1', true], ['2.0.0+build.7', true], ['invalid', false],
]) {
  test(`runtime SemVer precedence ${version}: ${accepted ? 'accepted' : 'rejected'}`, (t) => {
    const f = compatibleRuntime(t);
    f.pkg.version = version;
    f.manifest();
    f.managed(f.install, 'must-not-fall-back');
    const before = fs.statSync(path.join(f.install, 'current-version')).mtimeMs;
    const result = f.probe();
    assert.equal(result.status, accepted ? 0 : 1, result.stderr);
    if (!accepted) assert.match(result.stderr, /strictly newer than 1.2.0/);
    assert.deepEqual(fs.readdirSync(f.home), ['.pi']);
    assert.equal(fs.statSync(path.join(f.install, 'current-version')).mtimeMs, before);
  });
}
for (const broken of ['missing export', 'broken import', 'not a CLI']) {
  test(`runtime rejects ${broken} without an installed Pi`, (t) => {
    const f = compatibleRuntime(t);
    if (broken === 'missing export') f.write(path.join(f.sdk, 'dist/core/session-manager.js'), 'export {};');
    if (broken === 'broken import') f.write(path.join(f.sdk, 'dist/core/session-manager.js'), 'import "missing-dependency";');
    if (broken === 'not a CLI') f.write(path.join(f.sdk, 'dist/cli.js'), 'export {};');
    const result = f.probe();
    assert.equal(result.status, 1);
    assert.match(result.stderr, /missing capability|missing-dependency|lacks required RPC options/);
    assert.deepEqual(fs.readdirSync(f.home), []);
  });
}
