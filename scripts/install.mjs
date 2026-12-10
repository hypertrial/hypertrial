#!/usr/bin/env node
// Node stage of scripts/install. The sh stage has verified and unpacked Node into <env>/tools/node
// and then execs it with --env and --pair. Test-only flags: --home, --mirror, --fill-mirror.
import { execFileSync } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { chmodSync, copyFileSync, existsSync, lstatSync, mkdirSync, readFileSync, readdirSync, renameSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { basename, dirname, join, relative } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';

export const DEFAULT_PORT = 4310;
const repo = dirname(dirname(fileURLToPath(import.meta.url)));
const lock = JSON.parse(readFileSync(new URL('./install.lock.json', import.meta.url), 'utf8'));
const fail = (message) => { throw new Error(message); };
const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');
const suffix = () => randomBytes(6).toString('hex');
const exists = (path) => lstatSync(path, { throwIfNoEntry: false }) !== undefined;
const run = (file, args, options = {}) => execFileSync(file, args, { stdio: 'inherit', ...options });
const output = (file, args, options = {}) => execFileSync(file, args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'], ...options }).trim();
const fileName = (tool) => basename(new URL(tool.url).pathname);

// Every child process gets an explicit environment: the pinned bin directory first, and nothing else from the caller's shell.
export function toolEnv(env, home, extra = {}) {
  return { PATH: `${join(env, 'bin')}:/usr/bin:/bin`, HOME: home, TMPDIR: process.env.TMPDIR ?? '/tmp', LANG: 'en_US.UTF-8', UV_PYTHON_DOWNLOADS: 'never', ...extra };
}

export function verifyArtifact(path, expected) {
  const actual = sha256(readFileSync(path));
  if (actual !== expected) fail(`sha256 mismatch for ${basename(path)}: expected ${expected}, got ${actual}`);
}

// Fetches one artifact into dir (from the mirror or the official URL), then verifies it. A bad file is removed.
export function fetchArtifact(tool, dir, mirror) {
  if (new URL(tool.url).protocol !== 'https:') fail(`${tool.url} is not https`);
  const path = join(dir, fileName(tool));
  try {
    if (!exists(path)) {
      if (mirror) {
        if (!exists(join(mirror, fileName(tool)))) fail(`${fileName(tool)} is missing from ${mirror}`);
        copyFileSync(join(mirror, fileName(tool)), path);
      } else {
        run('curl', ['-fsSL', '--proto', '=https', '--proto-redir', '=https', '-o', path, tool.url], { stdio: ['ignore', 'ignore', 'inherit'] });
      }
    }
    verifyArtifact(path, tool.sha256);
  } catch (error) {
    rmSync(path, { force: true });
    throw error;
  }
  return path;
}

function unpack(name, tool, file, env) {
  const toolDir = join(env, 'tools', name);
  mkdirSync(toolDir, { recursive: true });
  if (tool.archive === 'binary') {
    const [saved] = Object.values(tool.bin);
    copyFileSync(file, join(toolDir, saved));
    chmodSync(join(toolDir, saved), 0o755);
  } else if (tool.archive === 'zip') {
    run('/usr/bin/ditto', ['-x', '-k', file, toolDir]);
  } else {
    run('tar', ['-xf', file, '-C', toolDir]);
  }
}

// Links are relative, so they stay valid inside the env directory.
function linkTool(name, tool, env) {
  const binDir = join(env, 'bin');
  mkdirSync(binDir, { recursive: true });
  for (const [link, rel] of Object.entries(tool.bin)) {
    const target = join(env, 'tools', name, rel);
    if (!exists(target)) fail(`the ${name} archive has no ${rel}`);
    symlinkSync(relative(binDir, target), join(binDir, link));
  }
}

export const mentatIdentity = (env, home) => JSON.parse(output(join(env, 'src/.venv/bin/mentat'), ['--version', '--json'], { env: toolEnv(env, home) }));

// Re-verifies a complete env: every archive hash, and the Mentat identity it reports.
export function isReusable(env, doc, home = homedir()) {
  try {
    const saved = JSON.parse(readFileSync(join(env, 'install.json'), 'utf8'));
    if (saved.pairSha !== basename(env)) return false;
    for (const [name, tool] of Object.entries(doc.tools)) {
      const record = saved.tools?.[name];
      if (record?.version !== tool.version || record?.sha256 !== tool.sha256) return false;
      verifyArtifact(join(env, 'downloads', fileName(tool)), tool.sha256);
    }
    const identity = mentatIdentity(env, home);
    return JSON.stringify(identity) === JSON.stringify(saved.mentat) && identity.codex === doc.tools.codex.version;
  } catch {
    return false;
  }
}

// Clears an incomplete or stale build, but keeps archives and the Node that is already unpacked.
export function resetEnv(env) {
  rmSync(join(env, 'install.json'), { force: true });
  for (const name of existsSync(env) ? readdirSync(env) : []) if (name !== 'downloads' && name !== 'tools') rmSync(join(env, name), { recursive: true, force: true });
  const tools = join(env, 'tools');
  for (const name of existsSync(tools) ? readdirSync(tools) : []) if (name !== 'node') rmSync(join(tools, name), { recursive: true, force: true });
}

export function writeAtomic(path, text, mode) {
  const temp = `${path}.${suffix()}.tmp`;
  try {
    writeFileSync(temp, text, { mode, flag: 'wx' });
    renameSync(temp, path);
  } finally {
    rmSync(temp, { force: true });
  }
}

export function readConfig(root) {
  const file = join(root, 'config.json');
  if (!lstatSync(file, { throwIfNoEntry: false })?.isFile()) return undefined;
  try { return JSON.parse(readFileSync(file, 'utf8')); } catch { return undefined; }
}

// Keeps the port of an existing valid config.json, else uses the default.
export function writeConfig(root, pairSha) {
  const kept = readConfig(root)?.port;
  const port = Number.isInteger(kept) && kept >= 1024 && kept <= 65535 ? kept : DEFAULT_PORT;
  writeAtomic(join(root, 'config.json'), `${JSON.stringify({ schemaVersion: 1, pairSha, port }, null, 2)}\n`, 0o600);
  return port;
}

export function linkBuildx(home, target) {
  const dir = join(home, '.docker', 'cli-plugins');
  mkdirSync(dir, { recursive: true });
  const link = join(dir, 'docker-buildx');
  const current = lstatSync(link, { throwIfNoEntry: false });
  if (current && !current.isSymbolicLink()) fail(`${link} is not a symlink. Move it aside, then run scripts/install again.`);
  const temp = `${link}.${suffix()}`;
  symlinkSync(target, temp);
  renameSync(temp, link);
}

const INFO_PLIST = `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleIdentifier</key>
	<string>com.hypertrial.duke</string>
	<key>CFBundleName</key>
	<string>Duke</string>
	<key>CFBundleExecutable</key>
	<string>Duke</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>LSMinimumSystemVersion</key>
	<string>13.0</string>
</dict>
</plist>
`;

// The launcher does not depend on the pair. It reads pairSha from config.json at each click.
// Every failure path tells the user what to do, since a Dock click has no terminal.
const LAUNCHER = `#!/bin/sh
root="$HOME/Library/Application Support/Hypertrial"
fail() { /usr/bin/osascript -e 'display alert "Duke is not installed correctly." message "Run scripts/install again."'; exit 1; }
sha=$(/usr/bin/plutil -extract pairSha raw -o - "$root/config.json") || fail
case $sha in *[!0-9a-f]*|'') fail;; esac; [ \${#sha} -eq 40 ] || fail
cd "$root/env/$sha/src/duke" || fail
[ -x "$root/env/$sha/bin/node" ] || fail
exec "$root/env/$sha/bin/node" --import tsx packages/server/src/launch.ts "$root/config.json"
`;

// Writes the bundle beside the old one, then swaps it in, so the old bundle is never half-replaced.
export function writeBundle(home) {
  const apps = join(home, 'Applications');
  mkdirSync(apps, { recursive: true });
  const staging = join(apps, `.Duke.app-${suffix()}`);
  const contents = join(staging, 'Duke.app', 'Contents');
  mkdirSync(join(contents, 'MacOS'), { recursive: true });
  writeFileSync(join(contents, 'Info.plist'), INFO_PLIST);
  writeFileSync(join(contents, 'MacOS', 'Duke'), LAUNCHER, { mode: 0o755 });
  chmodSync(join(contents, 'MacOS', 'Duke'), 0o755);
  const app = join(apps, 'Duke.app');
  try {
    if (exists(app)) renameSync(app, join(staging, 'previous.app'));
    renameSync(join(staging, 'Duke.app'), app);
  } finally {
    rmSync(staging, { recursive: true, force: true });
  }
}

export function pruneEnvs(envRoot, keep) {
  for (const name of readdirSync(envRoot)) if (!keep.includes(name)) rmSync(join(envRoot, name), { recursive: true, force: true });
}

const defaultRun = (file, args) => execFileSync(file, args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] });

// Only a real install adds the Dock tile. A --home run never touches the user's Dock.
export function installDock({ home, app, run = defaultRun }) {
  if (home !== undefined) return 'skipped';
  const url = pathToFileURL(`${app}/`).href;
  const listed = () => { try { return run('defaults', ['read', 'com.apple.dock', 'persistent-apps']); } catch { return ''; } };
  if (listed().includes(url)) return 'present';
  run('defaults', ['write', 'com.apple.dock', 'persistent-apps', '-array-add', `{tile-data={file-data={_CFURLString="${url}";_CFURLStringType=15;};file-type=41;};}`]);
  run('killall', ['Dock']);
  return 'added';
}

function checkTools(env, home) {
  const bin = join(env, 'bin'), e = toolEnv(env, home);
  if (output(join(bin, 'codex'), ['--version'], { env: e }) !== `codex-cli ${lock.tools.codex.version}`) fail(`codex is not ${lock.tools.codex.version}`);
  if (!output(join(bin, 'colima'), ['version'], { env: e }).includes(lock.tools.colima.version)) fail(`colima is not ${lock.tools.colima.version}`);
  if (!output(join(bin, 'docker'), ['--version'], { env: e }).includes(lock.tools.docker.version)) fail(`docker is not ${lock.tools.docker.version}`);
  if (output(join(bin, 'ant'), ['--version'], { env: e }) !== `ant version ${lock.tools.ant.version}`) fail(`ant is not ${lock.tools.ant.version}`);
}

// Builds the env in place. It is never renamed, since venvs and pnpm shims embed absolute paths.
function buildEnv({ env, pair, home, artifacts, mirror, extra, pnpmArgs }) {
  for (const [name, tool] of Object.entries(lock.tools)) {
    // Node was already verified and unpacked by the sh stage.
    if (name !== 'node') unpack(name, tool, fetchArtifact(tool, artifacts, mirror), env);
    linkTool(name, tool, env);
  }
  checkTools(env, home);

  const src = join(env, 'src'), archive = join(env, 'source.tar');
  mkdirSync(src);
  run('git', ['-C', repo, 'archive', '--format=tar', '-o', archive, pair]);
  run('tar', ['-xf', archive, '-C', src]);
  rmSync(archive, { force: true });

  const bin = join(env, 'bin'), e = toolEnv(env, home, extra);
  run(join(bin, 'uv'), ['sync', '--locked', '--no-dev', '--no-editable', '--python', join(bin, 'python3.12')], { cwd: src, env: e });
  const duke = join(src, 'duke');
  run(join(bin, 'pnpm'), ['install', '--frozen-lockfile', ...pnpmArgs], { cwd: duke, env: e });
  run(join(bin, 'pnpm'), ['build'], { cwd: duke, env: e });
  if (!exists(join(duke, 'packages/web/dist/index.html'))) fail('the Duke build has no packages/web/dist/index.html');

  const identity = mentatIdentity(env, home);
  if (identity.codex !== lock.tools.codex.version) fail(`Mentat reports Codex ${identity.codex}, expected ${lock.tools.codex.version}`);
  return identity;
}

function main(argv) {
  const { values } = parseArgs({
    args: argv, strict: true,
    options: { home: { type: 'string' }, mirror: { type: 'string' }, 'fill-mirror': { type: 'string' }, env: { type: 'string' }, pair: { type: 'string' } },
  });
  const { home, mirror, 'fill-mirror': fill, env, pair } = values;
  if (!env || !/^[0-9a-f]{40}$/.test(pair ?? '')) fail('scripts/install.mjs must be started by scripts/install');
  if (mirror && fill) fail('--mirror and --fill-mirror cannot be combined');

  const userHome = home ?? homedir();
  const root = join(userHome, 'Library', 'Application Support', 'Hypertrial');
  // A fill builds in a temporary env and keeps only the warmed caches.
  const cache = fill ?? mirror;
  const artifacts = fill ?? join(env, 'downloads');
  const extra = { ...(cache ? { UV_CACHE_DIR: join(cache, 'uv-cache') } : {}), ...(mirror ? { UV_OFFLINE: '1' } : {}) };
  const pnpmArgs = [...(cache ? ['--store-dir', join(cache, 'pnpm-store')] : []), ...(mirror ? ['--offline'] : [])];

  let complete = false;
  try {
    const reuse = !fill && isReusable(env, lock, userHome);
    let identity;
    if (!reuse) {
      resetEnv(env);
      identity = buildEnv({ env, pair, home: userHome, artifacts, mirror, extra, pnpmArgs });
    }
    if (fill) {
      console.log(`Warmed the caches in ${fill}.`);
      return;
    }
    if (!reuse) writeAtomic(join(env, 'install.json'), `${JSON.stringify({
      pairSha: pair,
      tools: Object.fromEntries(Object.entries(lock.tools).map(([name, tool]) => [name, { version: tool.version, sha256: tool.sha256 }])),
      mentat: identity,
      installedAt: new Date().toISOString(),
    }, null, 2)}\n`, 0o600);
    complete = true;

    linkBuildx(userHome, join(env, 'tools', 'buildx', 'docker-buildx'));
    const previous = readConfig(root)?.pairSha;
    mkdirSync(join(root, 'logs'), { recursive: true, mode: 0o700 });
    writeConfig(root, pair);
    writeBundle(userHome);
    installDock({ home, app: join(userHome, 'Applications', 'Duke.app') });
    pruneEnvs(join(root, 'env'), [pair, previous].filter(Boolean));
    console.log('Duke is installed. Click Duke in the Dock.');
  } catch (error) {
    if (!complete) rmSync(env, { recursive: true, force: true });
    throw error;
  } finally {
    if (fill) rmSync(env, { recursive: true, force: true });
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    main(process.argv.slice(2));
  } catch (error) {
    console.error(`install: ${error.message}`);
    process.exitCode = 1;
  }
}
