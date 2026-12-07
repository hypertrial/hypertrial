import { afterEach, describe, expect, it } from 'vitest';
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { spawnSync } from 'node:child_process';
import { readMentatPin } from '../../packages/server/src/bridge';

const dirs: string[] = [];
afterEach(() => { for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true }); });

// Runs a copy of the script inside a temp root, so the real mentat-pair.json is never touched.
function run(identity: string, priorPin?: string, argv: string[] = []) {
  const root = mkdtempSync(join(tmpdir(), 'cockpit-pair-')); dirs.push(root);
  mkdirSync(join(root, 'scripts'));
  copyFileSync(resolve('scripts/pair-mentat.mjs'), join(root, 'scripts/pair-mentat.mjs'));
  if (priorPin !== undefined) writeFileSync(join(root, 'mentat-pair.json'), priorPin);
  const bin = join(root, 'mentat');
  writeFileSync(bin, `#!${process.execPath}\nconsole.log(${JSON.stringify(identity)});\n`);
  chmodSync(bin, 0o755);
  const result = spawnSync(process.execPath, [join(root, 'scripts/pair-mentat.mjs'), ...argv], { encoding: 'utf8', env: { ...process.env, MENTAT_BIN: bin } });
  return { result, pairFile: join(root, 'mentat-pair.json') };
}

describe('pair-mentat', () => {
  it('the committed mentat-pair.json is a real pin, not the placeholder', () => {
    const pin = readMentatPin();
    expect(pin.version).not.toBe('UNPINNED');
    expect(pin.packageDigest).toMatch(/^[a-f0-9]{64}$/);
  });
  it('pins the version, package digest and Codex version reported by Mentat', () => {
    const { result, pairFile } = run(JSON.stringify({ version: '0.2.0', packageDigest: 'a'.repeat(64), codex: '0.174.0' }));
    expect(result.status).toBe(0);
    expect(JSON.parse(readFileSync(pairFile, 'utf8'))).toEqual({ version: '0.2.0', packageDigest: 'a'.repeat(64), codex: '0.174.0' });
  });
  it('refuses a digest that is not SHA-256 and keeps the prior pin', () => {
    const prior = JSON.stringify({ version: '0.1.0', packageDigest: 'b'.repeat(64), codex: '0.174.0' }, null, 2) + '\n';
    const { result, pairFile } = run(JSON.stringify({ version: '0.2.0', packageDigest: 'UNPINNED', codex: '0.174.0' }), prior);
    expect(result.status).toBe(1);
    expect(result.stderr).toMatch(/SHA-256 packageDigest/);
    expect(readFileSync(pairFile, 'utf8')).toBe(prior);
  });
  it('refuses a Mentat build that does not report a Codex version', () => {
    const prior = JSON.stringify({ version: '0.1.0', packageDigest: 'b'.repeat(64), codex: '0.174.0' }, null, 2) + '\n';
    const { result, pairFile } = run(JSON.stringify({ version: '0.2.0', packageDigest: 'a'.repeat(64) }), prior);
    expect(result.status).toBe(1);
    expect(result.stderr).toMatch(/Codex version/);
    expect(readFileSync(pairFile, 'utf8')).toBe(prior);
  });
});

describe('pair-mentat --check', () => {
  const build = { version: '0.2.0', packageDigest: 'a'.repeat(64), codex: '0.174.0' };
  const pinText = (pin: object) => JSON.stringify(pin, null, 2) + '\n';
  it('fails when the committed pin differs from the named build, and writes nothing', () => {
    const prior = pinText({ ...build, packageDigest: 'b'.repeat(64) });
    const { result, pairFile } = run(JSON.stringify(build), prior, ['--check']);
    expect(result.status).toBe(1);
    expect(result.stderr).toMatch(/pins Mentat 0\.2\.0 b{64}.*MENTAT_BIN is Mentat 0\.2\.0 a{64}.*Re-pin once/);
    expect(readFileSync(pairFile, 'utf8')).toBe(prior);
  });
  it('fails when only the Codex pin differs', () => {
    const { result } = run(JSON.stringify(build), pinText({ ...build, codex: '0.173.0' }), ['--check']);
    expect(result.status).toBe(1);
    expect(result.stderr).toMatch(/Codex 0\.173\.0/);
  });
  it('passes when the committed pin matches the named build, and writes nothing', () => {
    const prior = pinText(build);
    const { result, pairFile } = run(JSON.stringify(build), prior, ['--check']);
    expect(result.status).toBe(0);
    expect(result.stdout).toMatch(/matching MENTAT_BIN/);
    expect(readFileSync(pairFile, 'utf8')).toBe(prior);
  });
  it('requires a PR body to name the pinned packageDigest', () => {
    const dir = mkdtempSync(join(tmpdir(), 'cockpit-pr-body-')); dirs.push(dir);
    const body = join(dir, 'body.md');
    const prior = pinText(build);
    writeFileSync(body, 'Mentat build digest: 0123\n');
    const missing = run(JSON.stringify(build), prior, ['--check', '--pr-body', body]);
    expect(missing.result.status).toBe(1);
    expect(missing.result.stderr).toMatch(/does not name the pinned packageDigest/);
    writeFileSync(body, `Mentat build digest: ${build.packageDigest}\n`);
    const named = run(JSON.stringify(build), prior, ['--check', '--pr-body', body]);
    expect(named.result.status).toBe(0);
  });
});
