#!/usr/bin/env node
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { readFileSync, realpathSync } from 'node:fs';
import { basename, dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const gitAt = (cwd, ...args) => execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
const git = (...args) => gitAt(root, ...args);
const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');
const wheelSha256 = 'a378542a2eb55b7666a3f1ff52854f27bec837e97382ce86d0c0cbdaa5f5c3fb';
try {
  const args = process.argv.slice(2);
  const trial = args[0] === '--local-titanic-trial';
  const [commit, wheel, mentatSource, expectedWheel] = trial ? args.slice(1) : args;
  if (args.length !== (trial ? 5 : 2) || !/^[0-9a-f]{40}$/.test(commit ?? '') || !wheel || (trial && !/^[0-9a-f]{64}$/.test(expectedWheel))) throw new Error('Usage: node scripts/release-pair.mjs [--local-titanic-trial] <full HEAD commit> <Mentat wheel> [<Mentat source> <expected wheel SHA-256>]');
  if (git('rev-parse', '--show-toplevel') !== root) throw new Error('Run from the committed Cockpit checkout');
  if (git('rev-parse', 'HEAD') !== commit || git('rev-parse', `${commit}^{commit}`) !== commit) throw new Error('Commit must be the full current HEAD');
  if (git('status', '--porcelain', '--untracked-files=all')) throw new Error('Cockpit checkout must be clean');
  if (sha256(readFileSync(wheel)) !== (trial ? expectedWheel : wheelSha256)) throw new Error('Mentat wheel SHA-256 mismatch');
  const manifest = {
    schemaVersion: 1,
    status: 'private-prerelease',
    cockpit: { commit, tree: git('rev-parse', `${commit}^{tree}`), pnpmLockSha256: sha256(readFileSync(resolve(root, 'pnpm-lock.yaml'))) },
    predecessor: { cockpitCommit: 'b76973438f3afe73e61fe037280c0a3c99f8b683' },
    mentat: { sourceCommit: 'c3c4324b4604f74d9876ac6ec9925ea75ab776c6', sourceTree: '605dfe75094b7de1630b36b85b6853466230a1ff', uvLockSha256: '579cdb6bc6f0b63c05c8ada50124e0e198ee03c05f861bba14eeacd74d518595', wheel: 'hypertrial_mentat-0.1.2-py3-none-any.whl', wheelSha256 },
    runtime: { node: '26.10.0', pnpm: '10.29.3', python: '3.12.14', codex: '0.153.4' },
    images: { alpine: 'alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412', titanic: '127.0.0.1:5500/titanic-verify@sha256:5e26c7620039317b434f84e90a9e51e399510cdef204e773796b5df6bfc19b1d' },
  };
  if (trial) {
    const source = realpathSync(mentatSource);
    if (gitAt(source, 'rev-parse', '--show-toplevel') !== source || gitAt(source, 'status', '--porcelain', '--untracked-files=all')) throw new Error('Mentat checkout must be clean');
    if (!basename(wheel).endsWith('.whl')) throw new Error('Expected a Mentat wheel');
    manifest.status = 'local-titanic-trial';
    delete manifest.predecessor;
    manifest.mentat = { sourceCommit: gitAt(source, 'rev-parse', 'HEAD'), sourceTree: gitAt(source, 'rev-parse', 'HEAD^{tree}'), uvLockSha256: sha256(readFileSync(resolve(source, 'uv.lock'))), wheel: basename(wheel), wheelSha256: expectedWheel };
    manifest.runtime.codex = '0.159.0';
  }
  process.stdout.write(`${JSON.stringify(manifest, null, 2)}\n`);
} catch (error) {
  console.error(`release-pair: ${error.message}`);
  process.exitCode = 1;
}
