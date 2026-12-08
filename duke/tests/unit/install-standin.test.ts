import { execFile } from 'node:child_process';
import { lstatSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { request } from 'node:http';
import { userInfo } from 'node:os';
import { connect, createServer, type AddressInfo } from 'node:net';
import { join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { promisify } from 'node:util';
import type { Browser } from '@playwright/test';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { SOCKET_PATH_MAX } from '../../packages/server/src/config.js';

// Runs only from scripts/verify-install, which fills the mirror and sets both variables. It installs into a
// throwaway HOME, runs the installed launcher with open captured, and checks sign-in and server reuse.
const MINUTE = 60_000;
const SYSTEM_PATH = '/usr/bin:/bin:/usr/sbin:/sbin';
const repo = fileURLToPath(new URL('../../../', import.meta.url));
const runFile = promisify(execFile);
const enabled = process.env.DUKE_INSTALL_TESTS === '1';

// Preloaded into the launcher only. It records /usr/bin/open and osascript calls instead of running them.
const CAPTURE = `import cp from 'node:child_process';
import { appendFileSync } from 'node:fs';
import { syncBuiltinESMExports } from 'node:module';
const real = cp.execFile;
cp.execFile = function (file, args, ...rest) {
  if (file !== '/usr/bin/open' && file !== '/usr/bin/osascript') return real.call(cp, file, args, ...rest);
  appendFileSync(process.env.DUKE_TEST_CAPTURE, JSON.stringify({ file, args }) + '\\n');
  rest.at(-1)(null);
};
syncBuiltinESMExports();
`;

// Real-HOME locations the installer or launcher would write. Each must keep its inode and mtime. Library/Caches
// is large and shared, so only its top-level names are compared.
const realOwned = () => [
  ...['Applications/Duke.app', '.docker/cli-plugins/docker-buildx', 'Library/Application Support/Hypertrial', 'Library/pnpm', '.cache/uv']
    .map(path => `${path}=${fingerprint(join(userInfo().homedir, path))}`),
  `Library/Caches=${listing(join(userInfo().homedir, 'Library', 'Caches'))}`,
];
const fingerprint = (path: string) => {
  const stat = lstatSync(path, { throwIfNoEntry: false });
  return stat ? `${stat.ino}:${stat.mtimeMs}` : 'absent';
};
const listing = (path: string) => { try { return readdirSync(path).sort().join(','); } catch { return 'absent'; } };
const alive = (pid: number) => { try { process.kill(pid, 0); return true; } catch { return false; } };
const sleep = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));

function freePort() {
  return new Promise<number>((resolve, reject) => {
    const server = createServer();
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address() as AddressInfo;
      server.close(() => resolve(port));
    });
  });
}

function shutdown(socket: string) {
  return new Promise<void>(done => {
    const conn = connect(socket);
    conn.on('connect', () => conn.write('{"op":"shutdown"}\n'));
    conn.on('data', () => conn.end());
    conn.on('error', () => done());
    conn.on('close', () => done());
  });
}

function postLaunch(port: number, nonce: string) {
  return new Promise<{ status: number; body: string }>((resolve, reject) => {
    const req = request({
      host: '127.0.0.1', port, path: '/api/v1/launch', method: 'POST',
      headers: { Host: `127.0.0.1:${port}`, Origin: `http://127.0.0.1:${port}`, 'Content-Type': 'application/json' },
    }, res => {
      let body = '';
      res.setEncoding('utf8');
      res.on('data', chunk => { body += chunk; });
      res.on('end', () => resolve({ status: res.statusCode ?? 0, body }));
    });
    req.on('error', reject);
    req.end(JSON.stringify({ nonce }));
  });
}

describe.skipIf(!enabled)('installer stand-in', () => {
  const mirror = resolve(process.env.DUKE_INSTALL_MIRROR ?? '');
  let home = '', root = '', configPath = '', capture = '', savedTmp: string | undefined;
  let realBefore: string[] = [];
  let port = 0, pid = 0, nonce = '', browser: Browser | undefined;

  const installerEnv = () => ({ PATH: SYSTEM_PATH, HOME: home, TMPDIR: join(home, 'tmp'), LANG: 'en_US.UTF-8' });
  const config = () => JSON.parse(readFileSync(configPath, 'utf8')) as Record<string, unknown>;
  const install = () => runFile(join(repo, 'scripts/install'), ['--home', home, '--mirror', mirror], {
    cwd: repo, env: installerEnv(), maxBuffer: 64 * 1024 * 1024, timeout: 45 * MINUTE,
  });

  // Runs the installed bundle. Its open call is captured, so the URL (and nonce) is returned, not opened.
  async function launch() {
    rmSync(capture, { force: true });
    await runFile(join(home, 'Applications/Duke.app/Contents/MacOS/Duke'), [], {
      env: { ...installerEnv(), NODE_OPTIONS: `--import=${pathToFileURL(join(home, 'harness', 'capture-open.mjs'))}`, DUKE_TEST_CAPTURE: capture },
      timeout: 2 * MINUTE,
    });
    const calls = readFileSync(capture, 'utf8').trim().split('\n').map(line => JSON.parse(line) as { file: string; args: string[] });
    expect(calls.map(call => call.file)).toEqual(['/usr/bin/open']);
    return calls[0].args[0];
  }

  async function serverPid() {
    const { stdout } = await runFile('/bin/ps', ['-axww', '-o', 'pid=,command=']);
    const pids = stdout.split('\n')
      .filter(line => line.includes('packages/server/src/main.ts') && line.includes(configPath))
      .map(line => Number(line.trim().split(/\s+/)[0]));
    expect(pids).toHaveLength(1);
    return pids[0];
  }

  beforeAll(() => {
    if (!mirror || !process.env.DUKE_INSTALL_MIRROR) throw new Error('DUKE_INSTALL_MIRROR must name the mirror directory');
    // The space checks that the launcher and installer quote HOME. The socket path must still fit sun_path.
    home = mkdtempSync('/tmp/dk home-');
    root = join(home, 'Library', 'Application Support', 'Hypertrial');
    configPath = join(root, 'config.json');
    if (Buffer.byteLength(join(root, 'run', 'launch.sock')) > SOCKET_PATH_MAX) throw new Error(`The stand-in HOME makes the launch socket path longer than ${SOCKET_PATH_MAX} bytes.`);
    capture = join(home, 'harness', 'capture.jsonl');
    mkdirSync(join(home, 'tmp'));
    mkdirSync(join(home, 'harness'));
    writeFileSync(join(home, 'harness', 'capture-open.mjs'), CAPTURE);
    realBefore = realOwned();
    // Chromium's profile and any other temp files land in the throwaway HOME too.
    savedTmp = process.env.TMPDIR;
    process.env.TMPDIR = join(home, 'tmp');
  });

  afterAll(async () => {
    await browser?.close();
    if (pid && alive(pid)) {
      await shutdown(join(root, 'run', 'launch.sock'));
      for (let i = 0; i < 150 && alive(pid); i++) await sleep(100);
      if (alive(pid)) process.kill(pid, 'SIGKILL');
    }
    if (savedTmp === undefined) delete process.env.TMPDIR; else process.env.TMPDIR = savedTmp;
    if (home) rmSync(home, { recursive: true, force: true });
  });

  it('installs from the mirror into a fresh HOME', async () => {
    const { stdout } = await install();
    expect(stdout).toContain('Duke is installed. Click Duke in the Dock.');
    expect(Object.keys(config()).sort()).toEqual(['pairSha', 'port', 'schemaVersion']);
    expect(config()).toMatchObject({ schemaVersion: 1, port: 4310 });
    expect(lstatSync(configPath).mode & 0o777).toBe(0o600);
    expect(lstatSync(root).mode & 0o777).toBe(0o700);
    await runFile('/usr/bin/plutil', ['-lint', join(home, 'Applications/Duke.app/Contents/Info.plist')]);

    // The stand-in runs on a free port so it cannot clash with a Duke already on 4310.
    port = await freePort();
    writeFileSync(configPath, `${JSON.stringify({ ...config(), port }, null, 2)}\n`, { mode: 0o600 });
  }, 45 * MINUTE);

  it('a second install into the same HOME reuses the env and keeps the port', async () => {
    const env = join(root, 'env', config().pairSha as string);
    const record = join(env, 'install.json');
    const before = { text: readFileSync(record, 'utf8'), print: fingerprint(record), venv: fingerprint(join(env, 'src', '.venv')) };
    const { stdout } = await install();
    expect(stdout).toContain('Duke is installed.');
    expect(config()).toMatchObject({ port });
    expect(readFileSync(record, 'utf8')).toBe(before.text);
    expect(fingerprint(record)).toBe(before.print);
    expect(fingerprint(join(env, 'src', '.venv'))).toBe(before.venv);
  }, 15 * MINUTE);

  it('opens the installed Duke, renders the board and signs in without a nonce in the URL', async () => {
    const url = await launch();
    expect(url).toMatch(new RegExp(`^http://127\\.0\\.0\\.1:${port}/launch#n=[A-Za-z0-9_-]{43}$`));
    nonce = new URLSearchParams(new URL(url).hash.slice(1)).get('n') ?? '';
    pid = await serverPid();

    const { chromium } = await import('@playwright/test');
    browser = await chromium.launch();
    const page = await browser.newPage();
    await page.goto(url);
    await page.waitForSelector('section.flight-board', { state: 'visible', timeout: 60_000 });
    expect(new URL(page.url()).hash).toBe('');
    expect(page.url()).not.toContain('#n=');
    expect(await page.evaluate(async () => (await fetch('/api/v1/state')).status)).toBe(200);
  }, 10 * MINUTE);

  it('rejects a reused nonce with 401', async () => {
    expect((await postLaunch(port, nonce)).status).toBe(401);
  });

  it('a second launch reuses the same server process', async () => {
    const url = await launch();
    const second = new URLSearchParams(new URL(url).hash.slice(1)).get('n') ?? '';
    expect(second).not.toBe(nonce);
    expect(await serverPid()).toBe(pid);
    expect((await postLaunch(port, second)).status).toBe(200);
  }, 5 * MINUTE);

  it('writes nothing outside HOME except the mirror caches', async () => {
    expect(realOwned()).toEqual(realBefore);
    const { stdout } = await runFile('git', ['-C', repo, 'status', '--porcelain', '--untracked-files=all']);
    expect(stdout).toBe('');
  });
});
