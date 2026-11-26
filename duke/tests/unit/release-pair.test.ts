import { execFileSync, spawnSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, copyFileSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { test } from 'vitest';
import assert from 'node:assert/strict';

test('release packet rejects wrong wheel and dirty checkout without output', () => {
  const dir = mkdtempSync(join(tmpdir(), 'release-pair-'));
  const wheelDir = mkdtempSync(join(tmpdir(), 'release-wheel-'));
  try {
    mkdirSync(join(dir, 'scripts'));
    copyFileSync(resolve('scripts/release-pair.mjs'), join(dir, 'scripts/release-pair.mjs'));
    writeFileSync(join(dir, 'pnpm-lock.yaml'), 'lockfileVersion: 9\n');
    const git = (...args: string[]) => execFileSync('git', args, { cwd: dir, encoding: 'utf8' }).trim();
    git('init', '-q'); git('add', '.');
    git('-c', 'user.name=Test', '-c', 'user.email=test@example.invalid', 'commit', '-qm', 'fixture');
    const commit = git('rev-parse', 'HEAD');
    const wheel = join(wheelDir, 'wrong.whl');
    writeFileSync(wheel, 'wrong wheel');
    const run = (revision: string) => spawnSync(process.execPath, [join(dir, 'scripts/release-pair.mjs'), revision, wheel], { encoding: 'utf8' });
    const wrong = run(commit);
    assert.notEqual(wrong.status, 0); assert.equal(wrong.stdout, ''); assert.match(wrong.stderr, /SHA-256 mismatch/);
    assert.notEqual(run(commit.slice(0, 7)).status, 0);
    const wrongCommit = run('0'.repeat(40));
    assert.notEqual(wrongCommit.status, 0); assert.equal(wrongCommit.stdout, ''); assert.match(wrongCommit.stderr, /full current HEAD/);
    writeFileSync(join(dir, 'untracked'), 'dirty');
    const dirty = run(commit);
    assert.notEqual(dirty.status, 0); assert.equal(dirty.stdout, ''); assert.match(dirty.stderr, /must be clean/);
  } finally { rmSync(dir, { recursive: true, force: true }); rmSync(wheelDir, { recursive: true, force: true }); }
});
