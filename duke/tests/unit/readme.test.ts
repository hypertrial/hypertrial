import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import assert from 'node:assert/strict';
import { test } from 'vitest';

test('the documented demo pull uses the fixed runner context', () => {
  const readme = readFileSync(resolve('README.md'), 'utf8');
  const example = /^```sh\n(docker[^\n]* pull (alpine@sha256:[0-9a-f]{64}))\n```$/m.exec(readme);
  assert.ok(example, 'README must include the pinned demo image pull');
  const [, command, image] = example;
  const bin = mkdtempSync(join(tmpdir(), 'duke-demo-docker-'));
  try {
    writeFileSync(join(bin, 'docker'), '#!/bin/sh\nprintf "%s\\n" "$@"\n', { mode: 0o700 });
    const env: NodeJS.ProcessEnv = { ...process.env, PATH: `${bin}:${process.env.PATH}` };
    const result = spawnSync('/bin/sh', ['-c', command], { encoding: 'utf8', env });
    assert.equal(result.status, 0, result.stderr);
    assert.deepEqual(result.stdout.trim().split('\n'), ['--context', 'colima-mentat-runner', 'pull', image]);
  } finally {
    rmSync(bin, { recursive: true, force: true });
  }
});
