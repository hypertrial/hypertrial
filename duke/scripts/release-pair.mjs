#!/usr/bin/env node
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { basename, dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const gitAt = (cwd, ...args) => execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
const git = (...args) => gitAt(root, ...args);
const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');
// Mentat pin: the merged Mentat main commit (Mentat PR #91) and its built wheel. Replace these values together when the pair changes.
const MENTAT_COMMIT = 'f981c6f335cd8a3b52891871ce775c381c9c1458';
const MENTAT_TREE = '87161596c3b7c8da2435520356dac4a7477a7acc';
const MENTAT_UV_LOCK_SHA256 = '327bf76a700e5ca5d09bdd3f008ba5a99c86fff129ad7c8f0be82513233c5fd2';
const MENTAT_WHEEL = 'hypertrial_mentat-0.1.3.dev0-py3-none-any.whl';
const MENTAT_WHEEL_SHA256 = 'fceba2cc83be958f6903858e33d57fb08d58daffbf017219f4471580d316adee';
try {
  const args = process.argv.slice(2);
  const [commit, wheel] = args;
  if (args.length !== 2 || !/^[0-9a-f]{40}$/.test(commit ?? '') || !wheel) throw new Error('Usage: node scripts/release-pair.mjs <full HEAD commit> <Mentat wheel>');
  if (git('rev-parse', '--show-toplevel') !== root) throw new Error('Run from the committed Cockpit checkout');
  if (git('rev-parse', 'HEAD') !== commit || git('rev-parse', `${commit}^{commit}`) !== commit) throw new Error('Commit must be the full current HEAD');
  if (git('status', '--porcelain', '--untracked-files=all')) throw new Error('Cockpit checkout must be clean');
  const pending = Object.entries({ MENTAT_COMMIT, MENTAT_TREE, MENTAT_UV_LOCK_SHA256, MENTAT_WHEEL, MENTAT_WHEEL_SHA256 }).filter(([, value]) => value.startsWith('PENDING_')).map(([name]) => name);
  if (pending.length) throw new Error(`Mentat pins are still placeholders (${pending.join(', ')}). Set them in scripts/release-pair.mjs to the merged Mentat main commit and its built wheel.`);
  // Same shapes as cockpit-local.mjs validateManifest, so a typo fails here rather than at setup.
  const hex = (value, length) => new RegExp(`^[0-9a-f]{${length}}$`).test(value);
  if (!hex(MENTAT_COMMIT, 40) || !hex(MENTAT_TREE, 40) || !hex(MENTAT_UV_LOCK_SHA256, 64) || !hex(MENTAT_WHEEL_SHA256, 64) || basename(MENTAT_WHEEL) !== MENTAT_WHEEL || !MENTAT_WHEEL.endsWith('.whl')) throw new Error('Invalid Mentat pin: commit and tree must be 40 lowercase hex characters, SHA-256 values 64, and the wheel a .whl filename');
  if (sha256(readFileSync(wheel)) !== MENTAT_WHEEL_SHA256) throw new Error('Mentat wheel SHA-256 mismatch');
  // The Codex version is the one Mentat pairs with, so the release cannot name a different runtime.
  const { codex } = JSON.parse(readFileSync(resolve(root, 'mentat-pair.json'), 'utf8'));
  const manifest = {
    schemaVersion: 1,
    status: 'private-prerelease',
    cockpit: { commit, tree: git('rev-parse', `${commit}^{tree}`), pnpmLockSha256: sha256(readFileSync(resolve(root, 'pnpm-lock.yaml'))) },
    predecessor: { cockpitCommit: 'b76973438f3afe73e61fe037280c0a3c99f8b683' },
    mentat: { sourceCommit: MENTAT_COMMIT, sourceTree: MENTAT_TREE, uvLockSha256: MENTAT_UV_LOCK_SHA256, wheel: MENTAT_WHEEL, wheelSha256: MENTAT_WHEEL_SHA256 },
    runtime: { node: '26.10.0', pnpm: '10.29.3', python: '3.12.14', codex },
    images: { alpine: 'alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412' },
  };
  process.stdout.write(`${JSON.stringify(manifest, null, 2)}\n`);
} catch (error) {
  console.error(`release-pair: ${error.message}`);
  process.exitCode = 1;
}
