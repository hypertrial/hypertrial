#!/usr/bin/env node
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const git = (...args) => execFileSync('git', args, { cwd: root, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');
const wheelSha256 = '3b57ab265bcf08f7956dae7237611ff511ed29577220eecf7b3a6f7044df749b';
try {
  const [commit, wheel] = process.argv.slice(2);
  if (process.argv.length !== 4 || !/^[0-9a-f]{40}$/.test(commit ?? '') || !wheel) throw new Error('Usage: node scripts/release-pair.mjs <full HEAD commit> <Mentat wheel>');
  if (git('rev-parse', '--show-toplevel') !== root) throw new Error('Run from the committed Cockpit checkout');
  if (git('rev-parse', 'HEAD') !== commit || git('rev-parse', `${commit}^{commit}`) !== commit) throw new Error('Commit must be the full current HEAD');
  if (git('status', '--porcelain', '--untracked-files=all')) throw new Error('Cockpit checkout must be clean');
  if (sha256(readFileSync(wheel)) !== wheelSha256) throw new Error('Mentat wheel SHA-256 mismatch');
  const manifest = {
    schemaVersion: 1,
    status: 'private-prerelease',
    cockpit: { commit, tree: git('rev-parse', `${commit}^{tree}`), pnpmLockSha256: sha256(readFileSync(resolve(root, 'pnpm-lock.yaml'))) },
    predecessor: { cockpitCommit: 'b76973438f3afe73e61fe037280c0a3c99f8b683' },
    mentat: { sourceCommit: 'd7931bfa425163f78f3541dedb9430318799251d', sourceTree: 'c52ed07e93b4814651029490cb52ba9cfbc89701', uvLockSha256: '579cdb6bc6f0b63c05c8ada50124e0e198ee03c05f861bba14eeacd74d518595', wheel: 'hypertrial_mentat-0.1.2-py3-none-any.whl', wheelSha256 },
    runtime: { node: '26.10.0', pnpm: '10.29.3', python: '3.12.14', codex: '0.153.4' },
    images: { alpine: 'alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412', titanic: '127.0.0.1:5500/titanic-verify@sha256:5e26c7620039317b434f84e90a9e51e399510cdef204e773796b5df6bfc19b1d' },
  };
  process.stdout.write(`${JSON.stringify(manifest, null, 2)}\n`);
} catch (error) {
  console.error(`release-pair: ${error.message}`);
  process.exitCode = 1;
}
