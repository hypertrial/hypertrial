import { afterEach, describe, expect, it } from 'vitest';
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { spawnSync } from 'node:child_process';
import { readMentatPin } from '../../packages/server/src/bridge';

const dirs: string[] = [];
afterEach(() => { for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true }); });

// Runs a copy of the script inside a temp root, so the real mentat-pair.json is never touched.
function run(identity: string, priorPin?: string) {
  const root = mkdtempSync(join(tmpdir(), 'cockpit-pair-')); dirs.push(root);
  mkdirSync(join(root, 'scripts'));
  copyFileSync(resolve('scripts/pair-mentat.mjs'), join(root, 'scripts/pair-mentat.mjs'));
  if (priorPin !== undefined) writeFileSync(join(root, 'mentat-pair.json'), priorPin);
  const bin = join(root, 'mentat');
  writeFileSync(bin, `#!${process.execPath}\nconsole.log(${JSON.stringify(identity)});\n`);
  chmodSync(bin, 0o755);
  const result = spawnSync(process.execPath, [join(root, 'scripts/pair-mentat.mjs')], { encoding: 'utf8', env: { ...process.env, MENTAT_BIN: bin } });
  return { result, pairFile: join(root, 'mentat-pair.json') };
}

describe('pair-mentat', () => {
  it('the committed mentat-pair.json is a real pin, not the placeholder', () => {
    const pin = readMentatPin();
    expect(pin.version).not.toBe('UNPINNED');
    expect(pin.packageDigest).toMatch(/^[a-f0-9]{64}$/);
  });
  it('pins the version and package digest reported by Mentat', () => {
    const { result, pairFile } = run(JSON.stringify({ version: '0.2.0', packageDigest: 'a'.repeat(64) }));
    expect(result.status).toBe(0);
    expect(JSON.parse(readFileSync(pairFile, 'utf8'))).toEqual({ version: '0.2.0', packageDigest: 'a'.repeat(64) });
  });
  it('refuses a digest that is not SHA-256 and keeps the prior pin', () => {
    const prior = JSON.stringify({ version: '0.1.0', packageDigest: 'b'.repeat(64) }, null, 2) + '\n';
    const { result, pairFile } = run(JSON.stringify({ version: '0.2.0', packageDigest: 'UNPINNED' }), prior);
    expect(result.status).toBe(1);
    expect(result.stderr).toMatch(/SHA-256 packageDigest/);
    expect(readFileSync(pairFile, 'utf8')).toBe(prior);
  });
});
