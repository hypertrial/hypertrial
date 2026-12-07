import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import assert from 'node:assert/strict';
import { test } from 'vitest';

const sha = (s: string | Buffer) => createHash('sha256').update(s).digest('hex');
// The Codex version every profile pins, read from the committed pair.
const codex: string = JSON.parse(readFileSync(resolve('mentat-pair.json'), 'utf8')).codex;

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

test('setup commits only successful installs and up rejects changed source', () => {
  const root = mkdtempSync(join(tmpdir(), 'duke-local-'));
  const duke = join(root, 'duke'), mentat = join(root, 'mentat'), repo = join(root, 'repo'), bin = join(root, 'bin'), profile = join(root, 'profile');
  try {
    for (const dir of [duke, mentat, repo, bin]) mkdirSync(dir);
    mkdirSync(join(duke, 'scripts'));
    copyFileSync(resolve('scripts/duke-local.mjs'), join(duke, 'scripts/duke-local.mjs'));
    copyFileSync(resolve('mentat-pair.json'), join(duke, 'mentat-pair.json'));
    writeFileSync(join(duke, 'pnpm-lock.yaml'), 'duke lock');
    writeFileSync(join(mentat, 'uv.lock'), 'mentat lock');
    const git = (dir: string, ...args: string[]) => execFileSync('git', args, { cwd: dir, encoding: 'utf8' }).trim();
    for (const dir of [duke, mentat, repo]) {
      git(dir, 'init', '-q'); git(dir, 'add', '.');
      git(dir, '-c', 'user.name=Test', '-c', 'user.email=test@example.invalid', 'commit', '--allow-empty', '-qm', 'fixture');
    }
    const wheel = join(root, 'test-1.0-py3-none-any.whl'); writeFileSync(wheel, 'wheel');
    const manifest = join(root, 'manifest.json');
    writeFileSync(manifest, JSON.stringify({ schemaVersion: 1, status: 'private-prerelease', duke: { commit: git(duke, 'rev-parse', 'HEAD'), tree: git(duke, 'rev-parse', 'HEAD^{tree}'), pnpmLockSha256: sha('duke lock') }, mentat: { sourceCommit: git(mentat, 'rev-parse', 'HEAD'), sourceTree: git(mentat, 'rev-parse', 'HEAD^{tree}'), uvLockSha256: sha('mentat lock'), wheel: 'test-1.0-py3-none-any.whl', wheelSha256: sha('wheel') }, runtime: { node: process.versions.node, pnpm: '10.29.3', python: '3.12.14', codex } }));
    const script = (name: string, body: string) => { const p = join(bin, name); writeFileSync(p, `#!/bin/sh\n${body}\n`); chmodSync(p, 0o755); };
    script('python', 'echo "Python 3.12.14"');
    script('codex', `echo "codex-cli ${codex}"`);
    mkdirSync(join(duke, 'packages/server/src'), { recursive: true });
    writeFileSync(join(duke, 'packages/server/src/index.ts'), 'console.log([process.env.DUKE_OPEN_REPO, process.env.DUKE_ORIGIN].join("|"));');
    script('pnpm', 'if [ "$1" = --version ]; then echo 10.29.3; elif [ "$1" = build ]; then mkdir -p "$3" node_modules/.bin node_modules/tsx; echo built > "$3/index.html"; [ -z "$FAIL_BUILD" ] || exit 1; touch node_modules/.bin/tsx node_modules/tsx/index.js; fi');
    script('uv', 'if [ "$1" = python ]; then echo "$FAKE_PYTHON"; elif [ "$1" = sync ]; then mkdir -p "$UV_PROJECT_ENVIRONMENT/bin"; cp "$FAKE_PYTHON" "$UV_PROJECT_ENVIRONMENT/bin/python"; touch "$UV_PROJECT_ENVIRONMENT/bin/mentat"; fi');
    // Build artifacts are ignored, just as they are in a real checkout.
    writeFileSync(join(duke, '.gitignore'), 'packages/web/dist\nnode_modules\n');
    git(duke, 'add', '.'); git(duke, '-c', 'user.name=Test', '-c', 'user.email=test@example.invalid', 'commit', '-qm', 'add launch fixture');
    const m = JSON.parse(readFileSync(manifest, 'utf8')); m.duke.commit = git(duke, 'rev-parse', 'HEAD'); m.duke.tree = git(duke, 'rev-parse', 'HEAD^{tree}'); writeFileSync(manifest, JSON.stringify(m));
    const run = (argv: string[], extra: Record<string, string> = {}) => spawnSync(process.execPath, [join(duke, 'scripts/duke-local.mjs'), ...argv], { encoding: 'utf8', env: { ...process.env, PATH: `${bin}:${process.env.PATH}`, FAKE_PYTHON: join(bin, 'python'), ...extra } });
    const setup = ['setup', '--manifest', manifest, '--wheel', wheel, '--mentat-source', mentat, '--repo', repo, '--profile', profile];
    const first = run(setup); assert.equal(first.status, 0, first.stderr);
    const saved = readFileSync(join(profile, 'profile.json'), 'utf8');
    const up = run(['up', '--profile', profile]); assert.equal(up.status, 0, up.stderr); assert.match(up.stdout, /127\.0\.0\.1:4310$/m);
    chmodSync(profile, 0o755);
    const unsafe = run(['up', '--profile', profile]); assert.notEqual(unsafe.status, 0); assert.match(unsafe.stderr, /Unsafe private directory/);
    chmodSync(profile, 0o700);
    writeFileSync(wheel, 'wrong');
    const wrongWheel = run(setup); assert.notEqual(wrongWheel.status, 0); assert.match(wrongWheel.stderr, /Wheel filename or SHA-256 mismatch/);
    assert.equal(readFileSync(join(profile, 'profile.json'), 'utf8'), saved);
    writeFileSync(wheel, 'wheel');
    const emptyRepo = join(root, 'uncommitted-repo');
    mkdirSync(emptyRepo);
    git(emptyRepo, 'init', '-q');
    const emptySetup = setup.map(arg => arg === repo ? emptyRepo : arg);
    const uncommitted = run(emptySetup);
    assert.notEqual(uncommitted.status, 0);
    assert.match(uncommitted.stderr, /Repository must have a committed HEAD/);
    assert.equal(readFileSync(join(profile, 'profile.json'), 'utf8'), saved);
    const failure = run(setup, { FAIL_BUILD: '1' }); assert.notEqual(failure.status, 0); assert.equal(readFileSync(join(profile, 'profile.json'), 'utf8'), saved);
    const preserved = run(['up', '--profile', profile]); assert.equal(preserved.status, 0, preserved.stderr);
    m.runtime = { ...m.runtime, rehearsal: 'second packet' };
    writeFileSync(manifest, JSON.stringify(m));
    const second = run(setup); assert.equal(second.status, 0, second.stderr);
    assert.notEqual(JSON.parse(readFileSync(join(profile, 'profile.json'), 'utf8')).state, JSON.parse(saved).state);
    m.runtime.codex = '0.153.4'; writeFileSync(manifest, JSON.stringify(m));
    assert.ok(run(setup).stderr.includes(`Codex must be ${codex} for every profile`));
    // A profile built before the pin change must be rebuilt: up rejects its 0.153.4 manifest too.
    const profileFile = join(profile, 'profile.json'), current = readFileSync(profileFile, 'utf8');
    const stale = JSON.parse(current), staleManifest = JSON.parse(Buffer.from(stale.manifestBytes, 'base64').toString('utf8'));
    staleManifest.runtime.codex = '0.153.4'; const staleBytes = Buffer.from(JSON.stringify(staleManifest));
    stale.manifestBytes = staleBytes.toString('base64'); stale.manifestSha256 = sha(staleBytes);
    writeFileSync(profileFile, JSON.stringify(stale));
    assert.ok(run(['up', '--profile', profile]).stderr.includes(`Codex must be ${codex} for every profile`));
    writeFileSync(profileFile, current);
    m.runtime.codex = codex;
    writeFileSync(manifest, JSON.stringify(m));
    writeFileSync(join(mentat, 'uv.lock'), 'changed');
    const changed = run(['up', '--profile', profile]); assert.notEqual(changed.status, 0); assert.match(changed.stderr, /identity or cleanliness mismatch/);
  } finally { rmSync(root, { recursive: true, force: true }); }
});
