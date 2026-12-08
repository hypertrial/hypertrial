import { afterEach, describe, expect, it } from 'vitest';
import { chmodSync, existsSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { MentatBridge, assertPairedMentat, expectedMentatPin, inTreeMentat, mentatIdentity } from '../../packages/server/src/bridge';

const dirs: string[] = [], bridges: MentatBridge[] = [];
const identity = { version: '0.2.0', packageDigest: 'a'.repeat(64), codex: '0.174.0' };
const absent = join(tmpdir(), 'duke-no-in-tree-mentat', 'mentat');
const hasTree = existsSync(inTreeMentat);
afterEach(() => {
  for (const bridge of bridges.splice(0)) bridge.close();
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

function tempDir() { const dir = mkdtempSync(join(tmpdir(), 'duke-identity-')); dirs.push(dir); return dir; }
// A stand-in Mentat executable whose `--version --json` prints the given report.
function fakeMentat(report: string) {
  const bin = join(tempDir(), 'mentat');
  writeFileSync(bin, `#!/bin/sh\nprintf '%s\\n' '${report}'\n`);
  chmodSync(bin, 0o755);
  return bin;
}

describe('Mentat identity', () => {
  it('reads the version, package digest and Codex version a build reports', () => {
    expect(mentatIdentity(fakeMentat(JSON.stringify({ ...identity, extra: true })))).toEqual(identity);
  });
  it('refuses a report without a SHA-256 package digest or a Codex version', () => {
    expect(() => mentatIdentity(fakeMentat(JSON.stringify({ version: '0.2.0', packageDigest: 'UNPINNED', codex: '0.174.0' })))).toThrow(/SHA-256 packageDigest/);
    expect(() => mentatIdentity(fakeMentat(JSON.stringify({ version: '0.2.0', packageDigest: 'a'.repeat(64) })))).toThrow(/Codex version/);
  });
  it('names the next step when the in-tree build is missing', () => {
    expect(() => expectedMentatPin(absent)).toThrow(/uv sync --locked/);
  });
  it.skipIf(!hasTree)('expects the in-tree build when no release identity is set', () => {
    expect(expectedMentatPin()).toEqual(mentatIdentity(inTreeMentat));
  });
  it.skipIf(!hasTree)('checks a Mentat executable against the expected build before Duke runs it', () => {
    expect(() => assertPairedMentat(inTreeMentat)).not.toThrow();
    expect(() => assertPairedMentat(fakeMentat(JSON.stringify(identity)))).toThrow(/is not the paired Mentat build/);
  });
  it.skipIf(!hasTree)('refuses a MENTAT_BIN override that reports a different identity', async () => {
    const bin = join(tempDir(), 'override');
    const hello = { protocol: 2, instanceId: 'override', mentat: { ...mentatIdentity(inTreeMentat), packageDigest: 'b'.repeat(64) } };
    writeFileSync(bin, `#!${process.execPath}\nconst readline = require('node:readline');\nreadline.createInterface({input:process.stdin}).on('line', line => { const request = JSON.parse(line); console.log(JSON.stringify({id:request.id,result:${JSON.stringify(hello)}})); });\n`);
    chmodSync(bin, 0o755);
    const bridge = new MentatBridge(bin, join(tempDir(), 'state')); bridges.push(bridge);
    await expect(bridge.call('project.inspect')).rejects.toThrow(/not the paired build/);
  });
});
