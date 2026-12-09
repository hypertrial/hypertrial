import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, readlinkSync, rmSync, statSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, expect, test } from 'vitest';
import * as install from '../../../scripts/install.mjs';

const repoRoot = fileURLToPath(new URL('../../../', import.meta.url));
const lock = JSON.parse(readFileSync(join(repoRoot, 'scripts/install.lock.json'), 'utf8'));
const PAIR = 'a'.repeat(40);
const ALLOWED_HOSTS = ['nodejs.org', 'github.com', 'download.docker.com'];
const sha = (bytes: string | Buffer) => createHash('sha256').update(bytes).digest('hex');
const dirs: string[] = [];
const tmp = () => { const dir = mkdtempSync(join(tmpdir(), 'duke-install-')); dirs.push(dir); return dir; };
afterAll(() => { for (const dir of dirs) rmSync(dir, { recursive: true, force: true }); });
// scripts/install reads the lock with /usr/bin/plutil and verifies with shasum, so every test that runs it is macOS-only.
const onMac = process.platform === 'darwin';

// Fake tools on PATH for the sh preconditions. Each value is set per test through the environment.
const stubs = tmp();
const stub = (name: string, body: string) => { writeFileSync(join(stubs, name), `#!/bin/sh\n${body}\n`); chmodSync(join(stubs, name), 0o755); };
stub('uname', 'case $1 in -s) echo "${UNAME_S:-Darwin}";; -m) echo "${UNAME_M:-arm64}";; esac');
stub('sysctl', 'echo "${PROC_TRANSLATED:-0}"');
stub('sw_vers', 'echo "${MACOS_VERSION:-15.0}"');
stub('xcode-select', 'exit 0');

const git = (dir: string, ...args: string[]) => execFileSync('git', ['-c', 'user.name=Test', '-c', 'user.email=test@example.invalid', '-c', 'commit.gpgsign=false', ...args], { cwd: dir, encoding: 'utf8' }).trim();

// A committed copy of the installer with its own lock, so the sh stage reads the fixture's lock and checkout.
function fixtureRepo(doc = lock) {
  const dir = tmp();
  mkdirSync(join(dir, 'scripts'));
  copyFileSync(join(repoRoot, 'scripts/install'), join(dir, 'scripts/install'));
  copyFileSync(join(repoRoot, 'scripts/install.mjs'), join(dir, 'scripts/install.mjs'));
  chmodSync(join(dir, 'scripts/install'), 0o755);
  writeFileSync(join(dir, 'scripts/install.lock.json'), JSON.stringify(doc));
  git(dir, 'init', '-q');
  git(dir, 'add', '.');
  git(dir, 'commit', '-qm', 'fixture');
  return dir;
}

function runInstall(repo: string, home: string, args: string[], env: Record<string, string> = {}) {
  return spawnSync('/bin/sh', [join(repo, 'scripts/install'), ...args], { encoding: 'utf8', env: { PATH: `${stubs}:/usr/bin:/bin`, HOME: home, ...env } });
}

test('the lock pins ten tools from official https hosts, and matches the code and package pins', () => {
  expect(Object.keys(lock.tools).sort()).toEqual(['ant', 'buildx', 'codex', 'colima', 'docker', 'lima', 'node', 'pnpm', 'python', 'uv']);
  for (const tool of Object.values(lock.tools) as any[]) {
    const url = new URL(tool.url);
    expect(url.protocol).toBe('https:');
    expect(ALLOWED_HOSTS).toContain(url.hostname);
    expect(tool.sha256).toMatch(/^[0-9a-f]{64}$/);
    expect(['tar.gz', 'zip', 'binary']).toContain(tool.archive);
    expect(Object.keys(tool.bin).length).toBeGreaterThan(0);
  }
  const autonomy = readFileSync(join(repoRoot, 'src/mentat/autonomy_runtime.py'), 'utf8');
  expect(autonomy).toContain(`CODEX_VERSION = "${lock.tools.codex.version}"`);
  const pkg = JSON.parse(readFileSync(join(repoRoot, 'duke/package.json'), 'utf8'));
  expect(pkg.packageManager).toBe(`pnpm@${lock.tools.pnpm.version}`);
});

test('a byte-flipped archive from the mirror is refused before anything is unpacked', () => {
  const tool = { version: '1', url: 'https://github.com/example/tool-1.tar.gz', sha256: sha('good archive'), archive: 'tar.gz', bin: { tool: 'tool' } };
  const mirror = tmp();
  writeFileSync(join(mirror, 'tool-1.tar.gz'), 'good archiv!');
  const env = join(tmp(), PAIR), downloads = join(env, 'downloads');
  mkdirSync(downloads, { recursive: true });
  expect(() => install.fetchArtifact(tool, downloads, mirror)).toThrow(/sha256 mismatch for tool-1\.tar\.gz/);
  expect(existsSync(join(downloads, 'tool-1.tar.gz'))).toBe(false);
  expect(readdirSync(env)).toEqual(['downloads']);
});

test('reuse re-verifies every archive and the Mentat identity', () => {
  const home = tmp(), env = join(tmp(), PAIR);
  const tool = { version: '1', url: 'https://github.com/example/tool-1.tar.gz', sha256: sha('tool bytes'), archive: 'tar.gz', bin: { tool: 'tool' } };
  const codex = { version: '0.174.0', url: 'https://github.com/example/codex.tar.gz', sha256: sha('codex bytes'), archive: 'tar.gz', bin: { codex: 'bin/codex' } };
  const doc = { tools: { tool, codex } };
  mkdirSync(join(env, 'downloads'), { recursive: true });
  writeFileSync(join(env, 'downloads', 'tool-1.tar.gz'), 'tool bytes');
  writeFileSync(join(env, 'downloads', 'codex.tar.gz'), 'codex bytes');
  mkdirSync(join(env, 'src/.venv/bin'), { recursive: true });
  const identity = { version: '0.1.0', packageDigest: 'b'.repeat(64), codex: '0.174.0' };
  writeFileSync(join(env, 'src/.venv/bin/mentat'), `#!/bin/sh\necho '${JSON.stringify(identity)}'\n`);
  chmodSync(join(env, 'src/.venv/bin/mentat'), 0o755);
  const saved = { pairSha: PAIR, tools: { tool: { version: '1', sha256: tool.sha256 }, codex: { version: '0.174.0', sha256: codex.sha256 } }, mentat: identity, installedAt: '2026-12-08T00:00:00.000Z' };
  writeFileSync(join(env, 'install.json'), JSON.stringify(saved));

  expect(install.isReusable(env, doc, home)).toBe(true);
  writeFileSync(join(env, 'downloads', 'tool-1.tar.gz'), 'tool bytez');
  expect(install.isReusable(env, doc, home)).toBe(false);
  writeFileSync(join(env, 'downloads', 'tool-1.tar.gz'), 'tool bytes');
  writeFileSync(join(env, 'install.json'), JSON.stringify({ ...saved, mentat: { ...identity, codex: '0.1.0' } }));
  expect(install.isReusable(env, doc, home)).toBe(false);
});

test('the sh preconditions refuse x86_64, Rosetta, Linux and macOS 12 before touching HOME', () => {
  const cases: [Record<string, string>, RegExp][] = [
    [{ UNAME_M: 'x86_64' }, /Apple silicon/],
    [{ PROC_TRANSLATED: '1' }, /Rosetta/],
    [{ UNAME_S: 'Linux' }, /installs only on macOS/],
    [{ MACOS_VERSION: '12.7.6' }, /macOS 13 or later/],
  ];
  for (const [env, message] of cases) {
    const repo = fixtureRepo(), home = tmp();
    const result = runInstall(repo, home, ['--home', home], env);
    expect(result.status).not.toBe(0);
    expect(result.stderr).toMatch(message);
    expect(existsSync(join(home, 'Library'))).toBe(false);
  }
});

test('a dirty checkout is refused before anything is created', () => {
  const repo = fixtureRepo(), home = tmp();
  writeFileSync(join(repo, 'untracked.txt'), 'change');
  const result = runInstall(repo, home, ['--home', home]);
  expect(result.status).not.toBe(0);
  expect(result.stderr).toMatch(/has changes/);
  expect(existsSync(join(home, 'Library'))).toBe(false);
});

test('tool children get a minimal environment, so poisoned variables never reach them', () => {
  const poisoned = { UV_PROJECT_ENVIRONMENT: '/poison', NODE_OPTIONS: '--require /poison.js', npm_config_registry: 'https://poison.example/' };
  Object.assign(process.env, poisoned);
  try {
    const seen = JSON.parse(execFileSync(process.execPath, ['-p', 'JSON.stringify(process.env)'], {
      encoding: 'utf8', env: install.toolEnv('/x/env', '/x/home', { UV_CACHE_DIR: '/x/cache' }),
    }));
    for (const key of Object.keys(poisoned)) expect(seen).not.toHaveProperty(key);
    expect(seen).toMatchObject({ PATH: '/x/env/bin:/usr/bin:/bin', HOME: '/x/home', LANG: 'en_US.UTF-8', UV_PYTHON_DOWNLOADS: 'never', UV_CACHE_DIR: '/x/cache' });
  } finally {
    for (const key of Object.keys(poisoned)) delete process.env[key];
  }
});

test.skipIf(!onMac)('a Node archive with the wrong sha fails closed and removes the env, including a stale one', () => {
  const doc = structuredClone(lock);
  doc.tools.node.sha256 = '0'.repeat(64);
  const repo = fixtureRepo(doc), home = tmp(), mirror = tmp();
  const pair = git(repo, 'rev-parse', 'HEAD');
  writeFileSync(join(mirror, basename(doc.tools.node.url)), 'not the pinned node');
  const root = join(home, 'Library', 'Application Support', 'Hypertrial');
  const env = join(root, 'env', pair);
  mkdirSync(join(env, 'junk'), { recursive: true });
  const result = runInstall(repo, home, ['--home', home, '--mirror', mirror]);
  expect(result.status).not.toBe(0);
  expect(result.stderr).toContain('sha256 mismatch for node-v26.10.0-darwin-arm64.tar.gz');
  expect(existsSync(env)).toBe(false);
  expect(existsSync(join(root, 'config.json'))).toBe(false);
});

test.skipIf(!onMac)('--fill-mirror warms the caches under its temp HOME and never touches the real one', () => {
  // Each pinned link becomes a fake executable in a fake archive. uv records the HOME it runs under.
  const seen = join(tmp(), 'home-seen');
  const fakeTool = [
    '#!/bin/sh',
    'case $(basename "$0") in',
    `  node) exec '${process.execPath}' "$@" ;;`,
    `  codex) echo "codex-cli ${lock.tools.codex.version}" ;;`,
    `  colima) echo "colima version ${lock.tools.colima.version}" ;;`,
    `  docker) echo "Docker version ${lock.tools.docker.version}" ;;`,
    `  ant) echo "ant version ${lock.tools.ant.version}" ;;`,
    `  uv) echo "$HOME" >> '${seen}'`,
    `    if [ "$1" = sync ]; then mkdir -p .venv/bin && printf '%s\\n' '#!/bin/sh' "echo '{\\"codex\\":\\"${lock.tools.codex.version}\\"}'" > .venv/bin/mentat && chmod +x .venv/bin/mentat; fi ;;`,
    '  pnpm) if [ "$1" = build ]; then mkdir -p packages/web/dist && : > packages/web/dist/index.html; fi ;;',
    'esac',
  ].join('\n') + '\n';
  const fill = tmp();
  const doc = structuredClone(lock);
  for (const [name, tool] of Object.entries(doc.tools) as [string, any][]) {
    const stage = tmp();
    for (const rel of Object.values(tool.bin) as string[]) {
      mkdirSync(join(stage, dirname(rel)), { recursive: true });
      writeFileSync(join(stage, rel), fakeTool, { mode: 0o755 });
    }
    tool.url = `https://github.com/example/${name}.tar.gz`;
    tool.archive = 'tar.gz';
    execFileSync('tar', ['-czf', join(fill, `${name}.tar.gz`), '-C', stage, '.']);
    tool.sha256 = sha(readFileSync(join(fill, `${name}.tar.gz`)));
  }
  const repo = fixtureRepo(doc);
  mkdirSync(join(repo, 'duke'));
  writeFileSync(join(repo, 'duke', 'package.json'), '{}\n');
  git(repo, 'add', '.');
  git(repo, 'commit', '-qm', 'duke');

  const home = tmp();
  const result = runInstall(repo, home, ['--fill-mirror', fill]);
  expect({ status: result.status, stderr: result.stderr }).toEqual({ status: 0, stderr: '' });
  expect(result.stdout).toContain(`Warmed the caches in ${fill}.`);
  const [seenHome] = readFileSync(seen, 'utf8').trim().split('\n');
  expect(seenHome).toMatch(/duke-fill\./);
  expect(readdirSync(home)).toEqual([]);
});

test('config.json is exact, 0600, keeps a valid port and falls back for an invalid one', () => {
  const root = tmp(), file = join(root, 'config.json');
  writeFileSync(file, JSON.stringify({ schemaVersion: 1, pairSha: 'c'.repeat(40), port: 4555 }));
  expect(install.writeConfig(root, PAIR)).toBe(4555);
  expect(JSON.parse(readFileSync(file, 'utf8'))).toEqual({ schemaVersion: 1, pairSha: PAIR, port: 4555 });
  expect(statSync(file).mode & 0o777).toBe(0o600);
  expect(readdirSync(root)).toEqual(['config.json']);
  writeFileSync(file, JSON.stringify({ schemaVersion: 1, pairSha: PAIR, port: 80 }));
  expect(install.writeConfig(root, PAIR)).toBe(4310);
  expect(JSON.parse(readFileSync(file, 'utf8')).port).toBe(4310);
});

test.skipIf(!onMac)('the bundle has a lint-clean Info.plist and the launcher from the spec, and a rewrite replaces it', () => {
  const home = tmp();
  install.writeBundle(home);
  const contents = join(home, 'Applications', 'Duke.app', 'Contents');
  execFileSync('plutil', ['-lint', join(contents, 'Info.plist')]);
  const expected: Record<string, string> = { CFBundleIdentifier: 'com.hypertrial.duke', CFBundleName: 'Duke', CFBundleExecutable: 'Duke', CFBundlePackageType: 'APPL', LSMinimumSystemVersion: '13.0' };
  for (const [key, value] of Object.entries(expected)) expect(execFileSync('plutil', ['-extract', key, 'raw', '-o', '-', join(contents, 'Info.plist')], { encoding: 'utf8' }).trim()).toBe(value);
  const launcher = [
    '#!/bin/sh',
    'root="$HOME/Library/Application Support/Hypertrial"',
    'fail() { /usr/bin/osascript -e \'display alert "Duke is not installed correctly." message "Run scripts/install again."\'; exit 1; }',
    'sha=$(/usr/bin/plutil -extract pairSha raw -o - "$root/config.json") || fail',
    'case $sha in *[!0-9a-f]*|\'\') fail;; esac; [ ${#sha} -eq 40 ] || fail',
    'cd "$root/env/$sha/src/duke" || fail',
    '[ -x "$root/env/$sha/bin/node" ] || fail',
    'exec "$root/env/$sha/bin/node" --import tsx packages/server/src/launch.ts "$root/config.json"',
  ].join('\n') + '\n';
  expect(readFileSync(join(contents, 'MacOS', 'Duke'), 'utf8')).toBe(launcher);
  expect(statSync(join(contents, 'MacOS', 'Duke')).mode & 0o777).toBe(0o755);
  install.writeBundle(home);
  expect(readdirSync(join(home, 'Applications'))).toEqual(['Duke.app']);
});

test('the Dock tile is skipped under --home, and added once otherwise', () => {
  const app = '/Users/example/Applications/Duke.app';
  const url = 'file:///Users/example/Applications/Duke.app/';
  const calls: string[][] = [];
  const dock = (listing: string) => (file: string, args: string[]) => {
    calls.push([file, ...args]);
    return file === 'defaults' && args[0] === 'read' ? listing : '';
  };
  expect(install.installDock({ home: '/tmp/somewhere', app, run: dock('') })).toBe('skipped');
  expect(calls).toEqual([]);
  expect(install.installDock({ app, run: dock('') })).toBe('added');
  expect(calls.filter(call => call[1] === 'write')).toHaveLength(1);
  expect(calls.at(-1)).toEqual(['killall', 'Dock']);
  calls.length = 0;
  expect(install.installDock({ app, run: dock(`_CFURLString = "${url}";`) })).toBe('present');
  expect(calls.filter(call => call[1] === 'write')).toHaveLength(0);
});

test('the buildx link replaces a symlink and refuses a regular file', () => {
  const home = tmp(), link = join(home, '.docker', 'cli-plugins', 'docker-buildx');
  mkdirSync(join(home, '.docker', 'cli-plugins'), { recursive: true });
  symlinkSync('/old/buildx', link);
  install.linkBuildx(home, '/new/buildx');
  expect(readlinkSync(link)).toBe('/new/buildx');
  rmSync(link);
  writeFileSync(link, 'a homebrew file');
  expect(() => install.linkBuildx(home, '/new/buildx')).toThrow(/not a symlink/);
  expect(readFileSync(link, 'utf8')).toBe('a homebrew file');
});

test('prune keeps the current and previous pairs and removes the rest', () => {
  const envRoot = tmp();
  const [current, previous, older] = ['1', '2', '3'].map(digit => digit.repeat(40));
  for (const name of [current, previous, older]) mkdirSync(join(envRoot, name));
  install.pruneEnvs(envRoot, [current, previous]);
  expect(readdirSync(envRoot).sort()).toEqual([current, previous].sort());
});
