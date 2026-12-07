#!/usr/bin/env node
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { basename, dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const gitAt = (cwd, ...args) => execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
const git = (...args) => gitAt(root, ...args);
const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');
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
  if (args.length !== 2 || !/^[0-9a-f]{40}$/.test(commit ?? '') || !wheel?.endsWith('.whl')) throw new Error('Usage: node scripts/release-pair.mjs <full HEAD commit> <Mentat .whl>');
  // Duke is a subdirectory of the monorepo, so the checkout root is its parent.
  const checkout = resolve(root, '..');
  if (git('rev-parse', '--show-toplevel') !== checkout) throw new Error('Run from the committed Duke checkout');
  if (git('rev-parse', 'HEAD') !== commit || git('rev-parse', `${commit}^{commit}`) !== commit) throw new Error('Commit must be the full current HEAD');
  if (git('status', '--porcelain', '--untracked-files=all')) throw new Error('Duke checkout must be clean');
  const wheelBytes = readFileSync(wheel);
  const identity = JSON.parse(execFileSync('python3', ['-I', '-c', WHEEL_IDENTITY, wheel], { encoding: 'utf8' }));
  if (!identity.version || !/^[0-9a-f]{64}$/.test(identity.packageDigest) || !/^\d+\.\d+\.\d+$/.test(identity.codex)) throw new Error('Mentat wheel does not report a version, a SHA-256 packageDigest and a Codex version');
  // The wheel must be a build of this checkout: its identity equals the in-tree build's, which is computed from the committed sources.
  const inTree = resolve(checkout, '.venv/bin/mentat');
  if (!existsSync(inTree)) throw new Error('The in-tree Mentat build is missing at .venv/bin/mentat. Run uv sync --locked at the repository root.');
  const reported = JSON.parse(execFileSync(inTree, ['--version', '--json'], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }));
  if (!['version', 'packageDigest', 'codex'].every(key => reported[key] === identity[key])) throw new Error(`Mentat wheel identity (${identity.version} ${identity.packageDigest}, Codex ${identity.codex}) does not equal the in-tree build of this checkout (${reported.version} ${reported.packageDigest}, Codex ${reported.codex}). Build the wheel from this commit.`);
  const tree = git('rev-parse', `${commit}^{tree}`);
  const manifest = {
    schemaVersion: 1,
    status: 'private-prerelease',
    duke: { commit, tree, pnpmLockSha256: sha256(readFileSync(resolve(root, 'pnpm-lock.yaml'))) },
    predecessor: { dukeCommit: 'b76973438f3afe73e61fe037280c0a3c99f8b683' },
    mentat: { sourceCommit: commit, sourceTree: tree, uvLockSha256: sha256(readFileSync(resolve(checkout, 'uv.lock'))), wheel: basename(wheel), wheelSha256: sha256(wheelBytes), identity },
    runtime: { node: '26.10.0', pnpm: '10.29.3', python: '3.12.14', codex: identity.codex },
    images: { alpine: 'alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412' },
  };
  process.stdout.write(`${JSON.stringify(manifest, null, 2)}\n`);
} catch (error) {
  console.error(`release-pair: ${error.message}`);
  process.exitCode = 1;
}
