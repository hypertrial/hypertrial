import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { afterEach, describe, test } from 'vitest';
import assert from 'node:assert/strict';

const sha256 = (bytes: string | Buffer) => createHash('sha256').update(bytes).digest('hex');
const git = (cwd: string, ...args: string[]) => execFileSync('git', args, { cwd, encoding: 'utf8' }).trim();
const scriptSource = readFileSync(resolve('scripts/release-pair.mjs'), 'utf8');
const lockBytes = 'lockfileVersion: 9\n';
const uvLockBytes = 'version = 1\n';
const codex = '0.174.0';
// Mentat's package files inside the wheel, keyed by their path under mentat/.
const mentatFiles: Record<string, string> = { '__init__.py': '"""Fixture."""\n', 'autonomy_runtime.py': `CODEX_VERSION = "${codex}"\n`, 'showcases/polaris/cli.py': 'print("fixture")\n' };
// The monorepo root holds Mentat's in-tree build under .venv, which git ignores.
const repo = resolve('..');
const inTreeMentat = join(repo, '.venv/bin/mentat');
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
// `inTree` is the .venv/bin/mentat the checkout's root would hold: a fixture report, or a path to link to.
function dukeFixture(source: string, inTree?: { report: unknown } | { link: string }) {
  const dir = tmp('release-pair-');
  const commit = checkout(dir, { '.gitignore': '.venv/\n', 'uv.lock': uvLockBytes, 'duke/scripts/release-pair.mjs': source, 'duke/pnpm-lock.yaml': lockBytes });
  if (inTree) {
    mkdirSync(join(dir, '.venv/bin'), { recursive: true });
    const bin = join(dir, '.venv/bin/mentat');
    if ('link' in inTree) symlinkSync(inTree.link, bin);
    else writeFileSync(bin, `#!/bin/sh\nprintf '%s\\n' '${JSON.stringify(inTree.report)}'\n`, { mode: 0o755 });
  }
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

test('release packet records the wheel, its SHA-256, uv.lock and the identity the in-tree build reports', () => {
  const wheelName = 'hypertrial_mentat-9.9.9-py3-none-any.whl';
  const wheel = mentatWheel(wheelName, '9.9.9');
  const identity = expectedIdentity('9.9.9');
  const duke = dukeFixture(scriptSource, { report: identity });
  const ok = duke.run(duke.commit, wheel);
  assert.equal(ok.status, 0, ok.stderr);
  const manifest = JSON.parse(ok.stdout);
  assert.equal(manifest.status, 'private-prerelease');
  assert.equal(manifest.duke.commit, duke.commit);
  assert.equal(manifest.duke.pnpmLockSha256, sha256(lockBytes));
  assert.deepEqual(manifest.mentat, { sourceCommit: duke.commit, sourceTree: manifest.duke.tree, uvLockSha256: sha256(uvLockBytes), wheel: wheelName, wheelSha256: sha256(readFileSync(wheel)), identity });
  assert.equal(manifest.runtime.codex, codex);
});

test('release packet refuses a wheel whose identity is not the in-tree build of this checkout', () => {
  const wheel = mentatWheel('hypertrial_mentat-9.9.9-py3-none-any.whl', '9.9.9');
  const duke = dukeFixture(scriptSource, { report: { ...expectedIdentity('9.9.9'), packageDigest: 'b'.repeat(64) } });
  const result = duke.run(duke.commit, wheel);
  assert.notEqual(result.status, 0); assert.equal(result.stdout, ''); assert.match(result.stderr, /does not equal the in-tree build/);
});

test('release packet needs the in-tree build before it writes a manifest', () => {
  const wheel = mentatWheel('hypertrial_mentat-9.9.9-py3-none-any.whl', '9.9.9');
  const duke = dukeFixture(scriptSource);
  const result = duke.run(duke.commit, wheel);
  assert.notEqual(result.status, 0); assert.equal(result.stdout, ''); assert.match(result.stderr, /uv sync --locked/);
});

// Python computes the wheel identity and Mentat computes its own identity from the same sources, so they must agree.
describe.skipIf(!existsSync(inTreeMentat))('release wheel identity against Mentat', () => {
  test('matches the identity the in-tree build reports for the sources it was built from', () => {
    const out = tmp('release-cross-');
    execFileSync('uv', ['build', '--wheel', '--no-sources', '--offline', '--out-dir', out], { cwd: repo, stdio: 'pipe' });
    const [wheelName] = readdirSync(out).filter(name => name.endsWith('.whl'));
    assert.ok(wheelName, 'uv built a wheel');
    const duke = dukeFixture(scriptSource, { link: inTreeMentat });
    const result = duke.run(duke.commit, join(out, wheelName));
    assert.equal(result.status, 0, result.stderr);
    const reported = JSON.parse(execFileSync(inTreeMentat, ['--version', '--json'], { encoding: 'utf8' }));
    assert.deepEqual(JSON.parse(result.stdout).mentat.identity, reported);
  });
});
