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

// A Cockpit-shaped checkout whose release-pair.mjs is the given source.
function cockpitFixture(source: string) {
  const dir = tmp('release-pair-');
  const commit = checkout(dir, { 'scripts/release-pair.mjs': source, 'pnpm-lock.yaml': lockBytes });
  const run = (...argv: string[]) => spawnSync(process.execPath, [join(dir, 'scripts/release-pair.mjs'), ...argv], { encoding: 'utf8' });
  return { dir, commit, run };
}

function wheelFile(name: string, bytes: string): string {
  const path = join(tmp('release-wheel-'), name);
  writeFileSync(path, bytes);
  return path;
}

test('release packet rejects dirty checkout and mismatched commits without output', () => {
  const cockpit = cockpitFixture(scriptSource);
  const wheel = wheelFile('any.whl', 'wheel');
  const wrongCommit = cockpit.run('0'.repeat(40), wheel);
  assert.notEqual(wrongCommit.status, 0); assert.equal(wrongCommit.stdout, ''); assert.match(wrongCommit.stderr, /full current HEAD/);
  assert.notEqual(cockpit.run(cockpit.commit.slice(0, 7), wheel).status, 0);
  writeFileSync(join(cockpit.dir, 'untracked'), 'dirty');
  const dirty = cockpit.run(cockpit.commit, wheel);
  assert.notEqual(dirty.status, 0); assert.equal(dirty.stdout, ''); assert.match(dirty.stderr, /must be clean/);
});

// Shipped pins pass the placeholder and shape guards, so a wrong wheel is refused at the SHA-256 check.
test.skipIf(placeholdersPending)('normal mode with the shipped Mentat pins reaches the wheel check', () => {
  const wheelName = /^const MENTAT_WHEEL = '([^']+)';$/m.exec(scriptSource)?.[1];
  assert.ok(wheelName, 'shipped Mentat wheel name');
  const cockpit = cockpitFixture(scriptSource);
  const result = cockpit.run(cockpit.commit, wheelFile(wheelName, 'not the pinned wheel'));
  assert.notEqual(result.status, 0); assert.equal(result.stdout, '');
  assert.match(result.stderr, /Mentat wheel SHA-256 mismatch/);
});

test.skipIf(!placeholdersPending)('normal mode refuses the placeholder Mentat pins until they are set', () => {
  const cockpit = cockpitFixture(scriptSource);
  const result = cockpit.run(cockpit.commit, wheelFile('any.whl', 'wheel'));
  assert.notEqual(result.status, 0); assert.equal(result.stdout, '');
  assert.match(result.stderr, /Mentat pins are still placeholders \(MENTAT_COMMIT/);
  assert.match(result.stderr, /--local-titanic-trial/);
});

test('normal mode records the pinned Mentat main pair and Codex 0.159.0', () => {
  const wheelBytes = 'pinned wheel';
  const pins: Record<string, string> = {
    MENTAT_COMMIT: 'a'.repeat(40), MENTAT_TREE: 'b'.repeat(40), MENTAT_UV_LOCK_SHA256: sha256('mentat lock'),
    MENTAT_WHEEL: 'hypertrial_mentat-9.9.9-py3-none-any.whl', MENTAT_WHEEL_SHA256: sha256(wheelBytes),
  };
  // Inject test values into a copy of the script so the shipped placeholders stay untouched.
  const source = scriptSource.replace(/^const (MENTAT_\w+) = '[^']*';$/gm, (line, name: string) => name in pins ? `const ${name} = '${pins[name]}';` : line);
  assert.notEqual(source, scriptSource);
  const cockpit = cockpitFixture(source);
  const wheel = wheelFile(pins.MENTAT_WHEEL, wheelBytes);
  const ok = cockpit.run(cockpit.commit, wheel);
  assert.equal(ok.status, 0, ok.stderr);
  const manifest = JSON.parse(ok.stdout);
  assert.equal(manifest.status, 'private-prerelease');
  assert.equal(manifest.cockpit.commit, cockpit.commit);
  assert.equal(manifest.cockpit.pnpmLockSha256, sha256(lockBytes));
  assert.deepEqual(manifest.mentat, { sourceCommit: pins.MENTAT_COMMIT, sourceTree: pins.MENTAT_TREE, uvLockSha256: pins.MENTAT_UV_LOCK_SHA256, wheel: pins.MENTAT_WHEEL, wheelSha256: pins.MENTAT_WHEEL_SHA256 });
  assert.equal(manifest.runtime.codex, '0.159.0');
  const wrong = cockpit.run(cockpit.commit, wheelFile(pins.MENTAT_WHEEL, 'wrong wheel'));
  assert.notEqual(wrong.status, 0); assert.equal(wrong.stdout, ''); assert.match(wrong.stderr, /SHA-256 mismatch/);
});

test('normal mode rejects malformed Mentat pins before checking the wheel', () => {
  const badPins = { MENTAT_COMMIT: 'A'.repeat(40), MENTAT_TREE: 'b'.repeat(40), MENTAT_UV_LOCK_SHA256: 'c'.repeat(64), MENTAT_WHEEL: 'pinned.whl', MENTAT_WHEEL_SHA256: 'd'.repeat(64) };
  const source = scriptSource.replace(/^const (MENTAT_\w+) = '[^']*';$/gm, (line, name: string) => name in badPins ? `const ${name} = '${badPins[name as keyof typeof badPins]}';` : line);
  const cockpit = cockpitFixture(source);
  const result = cockpit.run(cockpit.commit, wheelFile('pinned.whl', 'wheel'));
  assert.notEqual(result.status, 0); assert.equal(result.stdout, '');
  assert.match(result.stderr, /Invalid Mentat pin/);
});

test('local Titanic trial records the trial Mentat checkout, wheel and Codex 0.159.0', () => {
  const cockpit = cockpitFixture(scriptSource);
  const mentat = tmp('release-mentat-');
  const mentatCommit = checkout(mentat, { 'uv.lock': 'mentat lock' });
  const wheelBytes = 'trial wheel';
  const wheel = wheelFile('hypertrial_mentat-trial-py3-none-any.whl', wheelBytes);
  const trial = cockpit.run('--local-titanic-trial', cockpit.commit, wheel, mentat, sha256(wheelBytes));
  assert.equal(trial.status, 0, trial.stderr);
  const manifest = JSON.parse(trial.stdout);
  assert.equal(manifest.status, 'local-titanic-trial');
  assert.equal(manifest.predecessor, undefined);
  assert.equal(manifest.cockpit.commit, cockpit.commit);
  assert.deepEqual(manifest.mentat, { sourceCommit: mentatCommit, sourceTree: git(mentat, 'rev-parse', 'HEAD^{tree}'), uvLockSha256: sha256('mentat lock'), wheel: 'hypertrial_mentat-trial-py3-none-any.whl', wheelSha256: sha256(wheelBytes) });
  assert.equal(manifest.runtime.codex, '0.159.0');
  const wrong = cockpit.run('--local-titanic-trial', cockpit.commit, wheel, mentat, '0'.repeat(64));
  assert.notEqual(wrong.status, 0); assert.equal(wrong.stdout, ''); assert.match(wrong.stderr, /SHA-256 mismatch/);
});
