import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { afterEach, test } from 'vitest';
import assert from 'node:assert/strict';

const sha256 = (bytes: string | Buffer) => createHash('sha256').update(bytes).digest('hex');
const git = (cwd: string, ...args: string[]) => execFileSync('git', args, { cwd, encoding: 'utf8' }).trim();
const scriptSource = readFileSync(resolve('scripts/release-pair.mjs'), 'utf8');
const placeholdersPending = /^const MENTAT_\w+ = 'PENDING_/m.test(scriptSource);
const lockBytes = 'lockfileVersion: 9\n';
const codex = '0.174.0';
// Mentat's package files inside the wheel, keyed by their path under mentat/.
const mentatFiles: Record<string, string> = { '__init__.py': '"""Fixture."""\n', 'autonomy_runtime.py': `CODEX_VERSION = "${codex}"\n`, 'showcases/polaris/cli.py': 'print("fixture")\n' };
const dirs: string[] = [];
const tmp = (prefix: string) => { const dir = mkdtempSync(join(tmpdir(), prefix)); dirs.push(dir); return dir; };
afterEach(() => { for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true }); });

// Creates a committed checkout from the given files and returns its full HEAD.
function checkout(dir: string, files: Record<string, string>): string {
  for (const [name, body] of Object.entries(files)) { mkdirSync(dirname(join(dir, name)), { recursive: true }); writeFileSync(join(dir, name), body); }
  git(dir, 'init', '-q'); git(dir, 'add', '.');
  git(dir, '-c', 'user.name=Test', '-c', 'user.email=test@example.invalid', 'commit', '-qm', 'fixture');
  return git(dir, 'rev-parse', 'HEAD');
}

// The monorepo checkout root holds Duke under duke/; the release script runs from duke/scripts.
function dukeFixture(source: string) {
  const dir = tmp('release-pair-');
  const commit = checkout(dir, { 'duke/scripts/release-pair.mjs': source, 'duke/pnpm-lock.yaml': lockBytes });
  const run = (...argv: string[]) => spawnSync(process.execPath, [join(dir, 'duke/scripts/release-pair.mjs'), ...argv], { encoding: 'utf8' });
  return { dir, commit, run };
}

function wheelFile(name: string, bytes: string | Buffer): string {
  const path = join(tmp('release-wheel-'), name);
  writeFileSync(path, bytes);
  return path;
}

// A real wheel: Mentat's package files, its METADATA and its Codex pin, zipped with Python.
function mentatWheel(name: string, version: string): string {
  const files: Record<string, string> = { [`hypertrial_mentat-${version}.dist-info/METADATA`]: `Metadata-Version: 2.1\nName: hypertrial-mentat\nVersion: ${version}\n` };
  for (const [rel, body] of Object.entries(mentatFiles)) files[`mentat/${rel}`] = body;
  const path = join(tmp('release-wheel-'), name);
  execFileSync('python3', ['-c', 'import json, sys, zipfile\nwith zipfile.ZipFile(sys.argv[1], "w") as wheel:\n    for name, body in json.load(sys.stdin).items(): wheel.writestr(name, body)', path], { input: JSON.stringify(files) });
  return path;
}

// The identity Mentat computes: sorted package files, each framed by name, length and bytes.
function expectedIdentity(version: string) {
  const digest = createHash('sha256');
  for (const rel of Object.keys(mentatFiles).sort()) {
    const data = Buffer.from(mentatFiles[rel]);
    digest.update(Buffer.concat([Buffer.from(rel), Buffer.from([0]), Buffer.from(String(data.length)), Buffer.from([0]), data]));
  }
  return { version, packageDigest: digest.digest('hex'), codex };
}

test('release packet rejects dirty checkout and mismatched commits without output', () => {
  const duke = dukeFixture(scriptSource);
  const wheel = wheelFile('any.whl', 'wheel');
  const wrongCommit = duke.run('0'.repeat(40), wheel);
  assert.notEqual(wrongCommit.status, 0); assert.equal(wrongCommit.stdout, ''); assert.match(wrongCommit.stderr, /full current HEAD/);
  assert.notEqual(duke.run(duke.commit.slice(0, 7), wheel).status, 0);
  writeFileSync(join(duke.dir, 'untracked'), 'dirty');
  const dirty = duke.run(duke.commit, wheel);
  assert.notEqual(dirty.status, 0); assert.equal(dirty.stdout, ''); assert.match(dirty.stderr, /must be clean/);
});

// Shipped pins pass the placeholder and shape guards, so a wrong wheel is refused at the SHA-256 check.
test.skipIf(placeholdersPending)('normal mode with the shipped Mentat pins reaches the wheel check', () => {
  const wheelName = /^const MENTAT_WHEEL = '([^']+)';$/m.exec(scriptSource)?.[1];
  assert.ok(wheelName, 'shipped Mentat wheel name');
  const duke = dukeFixture(scriptSource);
  const result = duke.run(duke.commit, wheelFile(wheelName, 'not the pinned wheel'));
  assert.notEqual(result.status, 0); assert.equal(result.stdout, '');
  assert.match(result.stderr, /Mentat wheel SHA-256 mismatch/);
});

test.skipIf(!placeholdersPending)('normal mode refuses the placeholder Mentat pins until they are set', () => {
  const duke = dukeFixture(scriptSource);
  const result = duke.run(duke.commit, wheelFile('any.whl', 'wheel'));
  assert.notEqual(result.status, 0); assert.equal(result.stdout, '');
  assert.match(result.stderr, /Mentat pins are still placeholders \(/);
});

test('normal mode records the wheel identity and the Codex version it reports', () => {
  const wheelName = 'hypertrial_mentat-9.9.9-py3-none-any.whl';
  const wheel = mentatWheel(wheelName, '9.9.9');
  const wheelBytes = readFileSync(wheel);
  const pins: Record<string, string> = { MENTAT_UV_LOCK_SHA256: sha256('mentat lock'), MENTAT_WHEEL: wheelName, MENTAT_WHEEL_SHA256: sha256(wheelBytes) };
  // Inject test values into a copy of the script so the shipped placeholders stay untouched.
  const source = scriptSource.replace(/^const (MENTAT_\w+) = '[^']*';$/gm, (line, name: string) => name in pins ? `const ${name} = '${pins[name]}';` : line);
  assert.notEqual(source, scriptSource);
  const duke = dukeFixture(source);
  const ok = duke.run(duke.commit, wheel);
  assert.equal(ok.status, 0, ok.stderr);
  const manifest = JSON.parse(ok.stdout);
  assert.equal(manifest.status, 'private-prerelease');
  assert.equal(manifest.duke.commit, duke.commit);
  assert.equal(manifest.duke.pnpmLockSha256, sha256(lockBytes));
  assert.equal(manifest.mentat.sourceCommit, duke.commit);
  assert.equal(manifest.mentat.sourceTree, manifest.duke.tree);
  assert.deepEqual(manifest.mentat, { sourceCommit: duke.commit, sourceTree: manifest.duke.tree, uvLockSha256: pins.MENTAT_UV_LOCK_SHA256, wheel: wheelName, wheelSha256: pins.MENTAT_WHEEL_SHA256, identity: expectedIdentity('9.9.9') });
  assert.equal(manifest.runtime.codex, codex);
  const wrong = duke.run(duke.commit, wheelFile(wheelName, 'wrong wheel'));
  assert.notEqual(wrong.status, 0); assert.equal(wrong.stdout, ''); assert.match(wrong.stderr, /SHA-256 mismatch/);
});

test('normal mode rejects malformed Mentat pins before checking the wheel', () => {
  const badPins = { MENTAT_UV_LOCK_SHA256: 'C'.repeat(64), MENTAT_WHEEL: 'pinned.whl', MENTAT_WHEEL_SHA256: 'd'.repeat(64) };
  const source = scriptSource.replace(/^const (MENTAT_\w+) = '[^']*';$/gm, (line, name: string) => name in badPins ? `const ${name} = '${badPins[name as keyof typeof badPins]}';` : line);
  const duke = dukeFixture(source);
  const result = duke.run(duke.commit, wheelFile('pinned.whl', 'wheel'));
  assert.notEqual(result.status, 0); assert.equal(result.stdout, '');
  assert.match(result.stderr, /Invalid Mentat pin/);
});
