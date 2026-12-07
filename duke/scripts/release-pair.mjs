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
// Mentat wheel pin: its uv.lock and the wheel built from this monorepo commit. Replace these values together when the pair changes.
const MENTAT_UV_LOCK_SHA256 = '327bf76a700e5ca5d09bdd3f008ba5a99c86fff129ad7c8f0be82513233c5fd2';
const MENTAT_WHEEL = 'hypertrial_mentat-0.1.3.dev0-py3-none-any.whl';
const MENTAT_WHEEL_SHA256 = 'fceba2cc83be958f6903858e33d57fb08d58daffbf017219f4471580d316adee';
// Mentat's identity from the wheel's own files, with the same digest as src/mentat/service.py identity().
const WHEEL_IDENTITY = String.raw`import hashlib, json, re, sys, zipfile
with zipfile.ZipFile(sys.argv[1]) as wheel:
    names = wheel.namelist()
    metadata = next(name for name in names if re.fullmatch(r"[^/]+\.dist-info/METADATA", name))
    version = re.search(r"^Version: (\S+)", wheel.read(metadata).decode(), re.M).group(1)
    digest = hashlib.sha256()
    for name in sorted(n for n in names if n.startswith("mentat/") and n.endswith(".py")):
        data = wheel.read(name)
        digest.update(name[len("mentat/"):].encode() + b"\0" + str(len(data)).encode() + b"\0" + data)
    codex = re.search(r'^CODEX_VERSION = "([^"]+)"', wheel.read("mentat/autonomy_runtime.py").decode(), re.M).group(1)
print(json.dumps({"version": version, "packageDigest": digest.hexdigest(), "codex": codex}))`;
try {
  const args = process.argv.slice(2);
  const [commit, wheel] = args;
  if (args.length !== 2 || !/^[0-9a-f]{40}$/.test(commit ?? '') || !wheel) throw new Error('Usage: node scripts/release-pair.mjs <full HEAD commit> <Mentat wheel>');
  // Duke is a subdirectory of the monorepo, so the checkout root is its parent.
  if (git('rev-parse', '--show-toplevel') !== resolve(root, '..')) throw new Error('Run from the committed Duke checkout');
  if (git('rev-parse', 'HEAD') !== commit || git('rev-parse', `${commit}^{commit}`) !== commit) throw new Error('Commit must be the full current HEAD');
  if (git('status', '--porcelain', '--untracked-files=all')) throw new Error('Duke checkout must be clean');
  const pending = Object.entries({ MENTAT_UV_LOCK_SHA256, MENTAT_WHEEL, MENTAT_WHEEL_SHA256 }).filter(([, value]) => value.startsWith('PENDING_')).map(([name]) => name);
  if (pending.length) throw new Error(`Mentat pins are still placeholders (${pending.join(', ')}). Set them in scripts/release-pair.mjs to the built wheel of this commit.`);
  // Same shapes as duke-local.mjs validateManifest, so a typo fails here rather than at setup.
  const hex = (value, length) => new RegExp(`^[0-9a-f]{${length}}$`).test(value);
  if (!hex(MENTAT_UV_LOCK_SHA256, 64) || !hex(MENTAT_WHEEL_SHA256, 64) || basename(MENTAT_WHEEL) !== MENTAT_WHEEL || !MENTAT_WHEEL.endsWith('.whl')) throw new Error('Invalid Mentat pin: SHA-256 values must be 64 lowercase hex characters, and the wheel must be a .whl filename');
  const wheelBytes = readFileSync(wheel);
  if (sha256(wheelBytes) !== MENTAT_WHEEL_SHA256) throw new Error('Mentat wheel SHA-256 mismatch');
  const identity = JSON.parse(execFileSync('python3', ['-I', '-c', WHEEL_IDENTITY, wheel], { encoding: 'utf8' }));
  if (!identity.version || !hex(identity.packageDigest, 64) || !/^\d+\.\d+\.\d+$/.test(identity.codex)) throw new Error('Mentat wheel does not report a version, a SHA-256 packageDigest and a Codex version');
  const tree = git('rev-parse', `${commit}^{tree}`);
  const manifest = {
    schemaVersion: 1,
    status: 'private-prerelease',
    duke: { commit, tree, pnpmLockSha256: sha256(readFileSync(resolve(root, 'pnpm-lock.yaml'))) },
    predecessor: { dukeCommit: 'b76973438f3afe73e61fe037280c0a3c99f8b683' },
    mentat: { sourceCommit: commit, sourceTree: tree, uvLockSha256: MENTAT_UV_LOCK_SHA256, wheel: MENTAT_WHEEL, wheelSha256: MENTAT_WHEEL_SHA256, identity },
    runtime: { node: '26.10.0', pnpm: '10.29.3', python: '3.12.14', codex: identity.codex },
    images: { alpine: 'alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412' },
  };
  process.stdout.write(`${JSON.stringify(manifest, null, 2)}\n`);
} catch (error) {
  console.error(`release-pair: ${error.message}`);
  process.exitCode = 1;
}
