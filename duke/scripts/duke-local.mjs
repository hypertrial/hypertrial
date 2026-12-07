#!/usr/bin/env node
import { createHash, randomBytes } from 'node:crypto';
import { execFileSync, spawn } from 'node:child_process';
import { chmodSync, existsSync, lstatSync, mkdirSync, readFileSync, readdirSync, realpathSync, renameSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { basename, dirname, isAbsolute, join, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const duke = realpathSync(resolve(dirname(fileURLToPath(import.meta.url)), '..'));
const defaultProfile = join(homedir(), 'Library/Application Support/Hypertrial Duke RC2');
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const run = (cmd, args, cwd, env = {}) => execFileSync(cmd, args, { cwd, encoding: 'utf8', env: { ...process.env, ...env }, stdio: ['ignore', 'pipe', 'pipe'] }).trim();
const fail = (message) => { throw new Error(message); };
const absolute = (value, label) => { if (!value || !isAbsolute(value)) fail(`${label} must be an absolute path`); return value; };
const canonical = (value, label) => realpathSync(absolute(value, label));
const contained = (child, parent) => child === parent || child.startsWith(parent + sep);
function privateDir(path) {
  mkdirSync(path, { recursive: true, mode: 0o700 });
  const st = lstatSync(path);
  if (!st.isDirectory() || st.isSymbolicLink() || st.uid !== process.getuid() || (st.mode & 0o077)) fail(`Unsafe private directory: ${path}`);
  return realpathSync(path);
}
function privateFile(path) {
  const st = lstatSync(path);
  if (!st.isFile() || st.isSymbolicLink() || st.uid !== process.getuid() || (st.mode & 0o077)) fail(`Unsafe profile file: ${path}`);
}
function source(path, commit, tree, lock, lockHash) {
  if (run('git', ['rev-parse', '--show-toplevel'], path) !== path || run('git', ['rev-parse', 'HEAD'], path) !== commit || run('git', ['rev-parse', 'HEAD^{tree}'], path) !== tree || run('git', ['status', '--porcelain', '--untracked-files=all'], path) || hash(readFileSync(join(path, lock))) !== lockHash) fail(`Source identity or cleanliness mismatch: ${path}`);
}
function validateManifest(m) {
  const sha = (s, n) => typeof s === 'string' && new RegExp(`^[0-9a-f]{${n}}$`).test(s);
  if (m?.schemaVersion !== 1 || m.status !== 'private-prerelease' || !sha(m.duke?.commit, 40) || !sha(m.duke?.tree, 40) || !sha(m.duke?.pnpmLockSha256, 64) || !sha(m.mentat?.sourceCommit, 40) || !sha(m.mentat?.sourceTree, 40) || !sha(m.mentat?.uvLockSha256, 64) || !sha(m.mentat?.wheelSha256, 64) || typeof m.mentat?.wheel !== 'string' || basename(m.mentat.wheel) !== m.mentat.wheel || !m.mentat.wheel.endsWith('.whl') || !['node', 'pnpm', 'python', 'codex'].every(k => /^\d+\.\d+\.\d+$/.test(m.runtime?.[k]))) fail('Invalid release manifest');
  const identity = m.mentat?.identity;
  if (typeof identity?.version !== 'string' || !identity.version || !sha(identity.packageDigest, 64) || !/^\d+\.\d+\.\d+$/.test(identity.codex)) fail('Invalid release manifest');
  if (m.runtime.codex !== identity.codex) fail(`Release Codex ${m.runtime.codex} does not match the Mentat identity Codex ${identity.codex}`);
}
function identities(m, mentat) {
  // Duke is a subdirectory of the Mentat repository, so both sources are checked in one checkout.
  source(mentat, m.duke.commit, m.duke.tree, 'duke/pnpm-lock.yaml', m.duke.pnpmLockSha256);
  source(mentat, m.mentat.sourceCommit, m.mentat.sourceTree, 'uv.lock', m.mentat.uvLockSha256);
  if (process.versions.node !== m.runtime.node || run('pnpm', ['--version'], duke) !== m.runtime.pnpm || run('codex', ['--version'], duke) !== `codex-cli ${m.runtime.codex}`) fail('Node, pnpm or Codex version mismatch');
}
function args(argv, allowed) {
  const out = {};
  for (let i = 0; i < argv.length; i += 2) {
    const key = argv[i];
    if (!allowed.includes(key) || out[key] !== undefined || !argv[i + 1] || argv[i + 1].startsWith('--')) fail(`Invalid option: ${key}`);
    out[key] = argv[i + 1];
  }
  return out;
}
function repoPath(value) {
  const path = canonical(value, 'Repository');
  if (run('git', ['rev-parse', '--show-toplevel'], path) !== path || run('git', ['rev-parse', '--is-bare-repository'], path) !== 'false') fail('Repository must be a Git checkout root');
  try {
    run('git', ['--no-replace-objects', 'rev-parse', '--verify', 'HEAD^{commit}'], path, { GIT_NO_LAZY_FETCH: '1', GIT_ALLOW_PROTOCOL: '' });
  } catch { fail(`Repository must have a committed HEAD: ${path}`); }
  return path;
}
function buildHash(path) {
  const entries = readdirSync(path, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name));
  return hash(entries.map(entry => {
    const file = join(path, entry.name);
    if (entry.isSymbolicLink() || (!entry.isDirectory() && !entry.isFile())) fail('Invalid build output');
    return `${entry.name}:${entry.isDirectory() ? buildHash(file) : hash(readFileSync(file))}`;
  }).join('\n'));
}
function setup(options) {
  const manifestBytes = readFileSync(canonical(options['--manifest'], 'Manifest'));
  const m = JSON.parse(manifestBytes); validateManifest(m);
  const mentat = canonical(options['--mentat-source'], 'Mentat source');
  const wheel = canonical(options['--wheel'], 'Wheel');
  const repo = repoPath(options['--repo']);
  const requestedProfile = absolute(options['--profile'] || defaultProfile, 'Profile');
  const port = options['--port'] || '4310';
  if (!/^[1-9]\d*$/.test(port) || Number(port) > 65535) fail('Invalid port');
  const wheelBytes = readFileSync(wheel);
  if (basename(wheel) !== m.mentat.wheel || hash(wheelBytes) !== m.mentat.wheelSha256) fail('Wheel filename or SHA-256 mismatch');
  identities(m, mentat);
  const python = run('uv', ['python', 'find', '--no-python-downloads', m.runtime.python], mentat, { UV_PYTHON_DOWNLOADS: 'never' });
  if (!isAbsolute(python) || run(python, ['--version'], mentat) !== `Python ${m.runtime.python}`) fail('Python version mismatch');
  // Resolve the existing ancestor before creating anything inside a checkout.
  let ancestor = requestedProfile;
  while (!existsSync(ancestor)) ancestor = dirname(ancestor);
  const future = resolve(realpathSync(ancestor), requestedProfile.slice(ancestor.length).replace(/^\/+/, ''));
  if ([duke, mentat, repo].some(p => contained(future, p) || contained(p, future))) fail('Profile must be separate from all checkouts');
  const profile = privateDir(requestedProfile);
  const file = join(profile, 'profile.json');
  if (existsSync(file)) privateFile(file);
  const digest = hash(manifestBytes);
  const state = privateDir(join(privateDir(join(profile, 'state')), digest));
  const envRoot = privateDir(join(profile, 'environments'));
  const env = join(envRoot, `${digest}-${randomBytes(8).toString('hex')}`);
  try {
    run('pnpm', ['install', '--frozen-lockfile'], duke);
    run('uv', ['sync', '--locked', '--no-dev', '--no-install-project', '--python', python], mentat, { UV_PROJECT_ENVIRONMENT: env, UV_PYTHON_DOWNLOADS: 'never' });
    chmodSync(env, 0o700);
    const stagedWheel = join(env, m.mentat.wheel);
    writeFileSync(stagedWheel, wheelBytes, { mode: 0o600, flag: 'wx' });
    run('uv', ['pip', 'install', '--python', join(env, 'bin/python'), '--no-deps', stagedWheel], mentat, { UV_PYTHON_DOWNLOADS: 'never' });
    rmSync(stagedWheel);
    run('uv', ['pip', 'check', '--python', join(env, 'bin/python')], mentat, { UV_PYTHON_DOWNLOADS: 'never' });
    const reported = JSON.parse(run(join(env, 'bin/mentat'), ['--version', '--json'], duke));
    if (!['version', 'packageDigest', 'codex'].every(k => reported[k] === m.mentat.identity[k])) fail('Installed Mentat does not report the release identity');
    const webDist = join(env, 'web');
    run('pnpm', ['build', '--outDir', webDist], duke);
    identities(m, mentat);
    if (!statSync(join(webDist, 'index.html')).isFile()) fail('Built application is missing index.html');
    const buildSha256 = buildHash(webDist);
    const data = { buildSha256, schemaVersion: 1, manifestBytes: manifestBytes.toString('base64'), manifestSha256: digest, duke, mentat, repo, state, env, port };
    const temp = join(profile, `.profile-${randomBytes(8).toString('hex')}`);
    try { writeFileSync(temp, JSON.stringify(data, null, 2) + '\n', { mode: 0o600, flag: 'wx' }); renameSync(temp, file); } finally { rmSync(temp, { force: true }); }
  } catch (error) { rmSync(env, { recursive: true, force: true }); throw error; }
  console.log(`Setup complete: ${profile}`);
}
function up(options) {
  const profile = privateDir(absolute(options['--profile'] || defaultProfile, 'Profile'));
  const file = join(profile, 'profile.json'); privateFile(file);
  const p = JSON.parse(readFileSync(file, 'utf8'));
  if (typeof p.manifestBytes !== 'string') fail('Invalid profile manifest');
  const bytes = Buffer.from(p.manifestBytes, 'base64');
  if (hash(bytes) !== p.manifestSha256) fail('Profile manifest digest mismatch');
  p.manifest = JSON.parse(bytes.toString('utf8'));
  validateManifest(p.manifest);
  if (p.schemaVersion !== 1 || p.duke !== duke || dirname(p.env) !== join(profile, 'environments') || !new RegExp(`^${p.manifestSha256}-[0-9a-f]{16}$`).test(basename(p.env)) || p.state !== join(profile, 'state', p.manifestSha256) || !/^[1-9]\d*$/.test(p.port) || Number(p.port) > 65535) fail('Invalid profile');
  privateDir(join(profile, 'state')); privateDir(p.state); privateDir(join(profile, 'environments')); privateDir(p.env);
  if (repoPath(p.repo) !== p.repo || canonical(p.mentat, 'Mentat source') !== p.mentat) fail('Profile path changed');
  identities(p.manifest, p.mentat);
  const python = join(p.env, 'bin/python');
  const webDist = join(p.env, 'web');
  run('uv', ['pip', 'check', '--python', python], p.mentat, { UV_PYTHON_DOWNLOADS: 'never' });
  if (run(python, ['--version'], duke) !== `Python ${p.manifest.runtime.python}` || !statSync(join(p.env, 'bin/mentat')).isFile() || !statSync(join(webDist, 'index.html')).isFile() || buildHash(webDist) !== p.buildSha256 || !existsSync(join(duke, 'node_modules/.bin/tsx'))) fail('Installation or build missing; rerun setup');
  const child = spawn(process.execPath, ['--import', 'tsx', 'packages/server/src/index.ts'], { cwd: duke, stdio: 'inherit', env: { ...process.env, MENTAT_BIN: join(p.env, 'bin/mentat'), DUKE_MENTAT_IDENTITY: JSON.stringify(p.manifest.mentat.identity), DUKE_DATA_DIR: p.state, DUKE_WEB_DIST: webDist, DUKE_OPEN_REPO: p.repo, PORT: p.port, DUKE_ORIGIN: `http://127.0.0.1:${p.port}` } });
  for (const signal of ['SIGINT', 'SIGTERM']) process.on(signal, () => child.kill(signal));
  child.on('error', error => { console.error(`duke-local: ${error.message}`); process.exitCode = 1; });
  child.on('exit', (code, signal) => { if (signal) { process.removeAllListeners(signal); process.kill(process.pid, signal); } else process.exitCode = code ?? 1; });
}
try {
  const [command, ...argv] = process.argv.slice(2);
  if (command === 'setup') setup(args(argv, ['--manifest', '--wheel', '--mentat-source', '--repo', '--profile', '--port']));
  else if (command === 'up') up(args(argv, ['--profile']));
  else fail('Usage: duke-local.mjs setup --manifest <path> --wheel <path> --mentat-source <path> --repo <path> [--profile <path>] [--port <port>] | up [--profile <path>]');
} catch (error) { console.error(`duke-local: ${error.message}${error.stderr ? `\n${error.stderr}` : ''}`); process.exitCode = 1; }
