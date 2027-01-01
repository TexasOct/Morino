import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { extname, join, relative } from 'node:path';
import test from 'node:test';

const crate = fileURLToPath(new URL('../..', import.meta.url));
const repository = fileURLToPath(new URL('../../../..', import.meta.url));
const jsExtensions = new Set(['.js', '.jsx', '.cjs', '.mjs']);
const scriptExtensions = new Set(['.js', '.jsx', '.ts', '.tsx', '.mts', '.cts', '.cjs', '.mjs']);
function files(directory) {
  return readdirSync(directory, { withFileTypes: true }).flatMap(entry => {
    if (['node_modules', 'target', '.git', '.nsh', 'build', '.wrangler', 'vendor', 'third-party'].includes(entry.name)) return [];
    const path = join(directory, entry.name);
    return entry.isDirectory() ? files(path) : entry.isFile() ? [path] : [];
  });
}

test('owned JavaScript uses mjs, while Pi Rust source and data fixtures contain no scripts', () => {
  // Archives, frozen evidence and external packages are deliberately outside
  // these live code roots. Do not rewrite third-party protocol filenames.
  const scripts = ['crates', 'apps', 'scripts', 'docs', 'packaging', '.github']
    .flatMap(root => files(join(repository, root)))
    .filter(path => jsExtensions.has(extname(path)));
  assert.deepEqual(scripts.filter(path => extname(path) !== '.mjs').map(path => relative(repository, path)), []);
  for (const root of ['src', 'tests/fixtures']) {
    assert.deepEqual(files(join(crate, root)).filter(path => scriptExtensions.has(extname(path))), [], root);
  }
});

test('embedded bridge has one mjs entry and explicit sibling imports', async () => {
  const entry = new URL('../../assets/app-bridge.mjs', import.meta.url);
  const source = readFileSync(entry, 'utf8');
  assert.match(source, /import liveness from ['"]\.\/liveness\.mjs['"]/);
  assert.match(source, /import morinoTools from ['"]\.\/morino-tools\.mjs['"]/);
  assert.match(source, /import subagents from ['"]\.\/subagents_bridge\.mjs['"]/);
  const { default: extension } = await import(entry);
  assert.equal(typeof extension, 'function');
  const inventory = readFileSync(join(crate, 'src/assets.rs'), 'utf8');
  assert.match(inventory, /BRIDGE_ENTRY: &str = "app-bridge\.mjs"/);
  assert.match(inventory, /morino-tools\.mjs/);
  assert.doesNotMatch(inventory, /\.ts\b|scripts\//);
  assert.match(inventory, /observer-parent\.mjs/);
  assert.match(inventory, /observer-child\.mjs/);
  assert.doesNotMatch(inventory, /subagents_preload|patch-pi-subagents|pi-subagents-monitoring/);
  for (const name of ['app-bridge.mjs', 'observer-parent.mjs', 'observer-child.mjs', 'subagents_bridge.mjs', 'subagents-registration.mjs']) {
    const module = readFileSync(new URL(`../../assets/${name}`, import.meta.url), 'utf8');
    assert.doesNotMatch(module, /registerHooks|chunk-[A-Z0-9]+|\.patch\.json|MORINO_SUBAGENTS_FULL_TREE/);
    if (name === 'observer-parent.mjs' || name === 'observer-child.mjs')
      assert.doesNotMatch(module, /pi-subagents/);
  }
});
