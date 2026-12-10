import { execFile, type ChildProcess } from 'node:child_process';
import { EventEmitter } from 'node:events';
import { appendFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, test, vi } from 'vitest';
import assert from 'node:assert/strict';
import { isPort, loadConfig, type DukeConfig } from '../../packages/server/src/config.js';
import { launch, openUrl, stopDuke } from '../../packages/server/src/launch.js';
import { listenLaunchSocket, type LaunchControl, type LaunchSocket } from '../../packages/server/src/launch-socket.js';

// execFile is stubbed so the URL test never opens a browser.
vi.mock('node:child_process', async importOriginal => ({
  ...(await importOriginal<typeof import('node:child_process')>()),
  execFile: vi.fn((_file: string, _args: string[], callback: (error: Error | null) => void) => callback(null)),
}));

const PAIR = 'a'.repeat(40), OLD_PAIR = 'b'.repeat(40), NONCE = 'n'.repeat(43);
const dirs: string[] = [], sockets: LaunchSocket[] = [];
afterEach(async () => {
  for (const socket of sockets.splice(0)) await socket.close();
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
  vi.mocked(execFile).mockClear();
});

// The root lives under tmpdir with a short prefix, so the socket path stays under the 103-byte limit.
function fixture() {
  const root = mkdtempSync(join(tmpdir(), 'dl-')); dirs.push(root);
  const configPath = join(root, 'config.json');
  writeFileSync(configPath, JSON.stringify({ schemaVersion: 1, pairSha: PAIR, port: 4310 }), { mode: 0o600 });
  mkdirSync(join(root, 'logs'), { mode: 0o700 });
  return { configPath, config: loadConfig(configPath) };
}

// The real launch socket from launch-socket.ts, with the peer check passed by stub. Returns the number of nonces it issued.
async function serve(config: DukeConfig, pairSha: string, onShutdown = () => {}) {
  const counter = { issued: 0 };
  const control: LaunchControl = {
    issueNonce: () => { counter.issued++; return NONCE; },
    shutdown: async () => onShutdown(),
  };
  const socket = await listenLaunchSocket({ path: config.socket, pairSha, python: 'unused', control, peerUid: async () => process.getuid!() });
  sockets.push(socket);
  return counter;
}

// A fake child that never exits. Its server starts in the background, as a real spawn would.
function spawnLater(start: () => unknown) {
  return () => { void start(); return new EventEmitter() as unknown as ChildProcess; };
}

// A fake child that writes one log line and exits at once, as a start that loses the port does.
function failingSpawn(config: DukeConfig, line: string) {
  return () => {
    appendFileSync(config.log, line);
    const child = new EventEmitter() as unknown as ChildProcess;
    setImmediate(() => child.emit('exit', 1));
    return child;
  };
}

test('starts a server that is not running, then asks it for a nonce', async () => {
  const { configPath, config } = fixture();
  let counter = { issued: 0 };
  const spawnServer = vi.fn(spawnLater(async () => { counter = await serve(config, PAIR); }));
  const open = vi.fn(async (_url: string) => {});

  await launch({ configPath, open, alert: vi.fn(), spawnServer });

  assert.equal(spawnServer.mock.calls.length, 1);
  assert.equal(counter.issued, 1);
  assert.deepEqual(open.mock.calls, [[`http://127.0.0.1:4310/launch#n=${NONCE}`]]);
});

test('reuses a running server on the same pair', async () => {
  const { configPath, config } = fixture();
  const counter = await serve(config, PAIR);
  const spawnServer = vi.fn(spawnLater(() => {}));
  const open = vi.fn(async (_url: string) => {});

  await launch({ configPath, open, alert: vi.fn(), spawnServer });

  assert.equal(spawnServer.mock.calls.length, 0);
  assert.equal(counter.issued, 1);
  assert.deepEqual(open.mock.calls, [[`http://127.0.0.1:4310/launch#n=${NONCE}`]]);
});

test('shuts down a server on another pair, then starts the right one', async () => {
  const { configPath, config } = fixture();
  let shutdowns = 0;
  await serve(config, OLD_PAIR, () => { shutdowns++; });
  let counter = { issued: 0 };
  const spawnServer = vi.fn(spawnLater(async () => { counter = await serve(config, PAIR); }));
  const open = vi.fn(async (_url: string) => {});

  await launch({ configPath, open, alert: vi.fn(), spawnServer });

  assert.equal(shutdowns, 1);
  assert.equal(spawnServer.mock.calls.length, 1);
  assert.equal(counter.issued, 1);
  assert.deepEqual(open.mock.calls, [[`http://127.0.0.1:4310/launch#n=${NONCE}`]]);
});

test('a port is an integer from 1024 to 65535', () => {
  for (const port of [1024, 4310, 65535]) assert.equal(isPort(port), true);
  for (const port of [80, 1023, 65536, 4310.5, Number.NaN, '4310', null, undefined]) assert.equal(isPort(port), false);
});

test('stopDuke shuts a running server down and reports when none was running', async () => {
  const { config } = fixture();
  assert.equal(await stopDuke(config.socket), false);
  let shutdowns = 0;
  await serve(config, PAIR, () => { shutdowns++; });

  assert.equal(await stopDuke(config.socket), true);
  assert.equal(shutdowns, 1);
  assert.equal(await stopDuke(config.socket), false);
});

test('a server that never answers fails with a clear error, and the user is alerted', async () => {
  const { configPath } = fixture();
  const alert = vi.fn();

  await assert.rejects(
    launch({ configPath, open: vi.fn(async (_url: string) => {}), alert, spawnServer: spawnLater(() => {}), startTimeoutMs: 300 }),
    /Duke did not answer on .* within 0.3 s\./,
  );
  assert.equal(alert.mock.calls.length, 1);
  assert.match(alert.mock.calls[0][0], /did not answer/);
});

test('a child that exits early does not alert while a second click is still starting the server', async () => {
  const { configPath, config } = fixture();
  const spawnServer = vi.fn(() => {
    setTimeout(() => { void serve(config, PAIR); }, 200);
    return failingSpawn(config, 'Error: listen EADDRINUSE: address already in use 127.0.0.1:4310\n')();
  });
  const alert = vi.fn();
  const open = vi.fn(async (_url: string) => {});

  await launch({ configPath, open, alert, spawnServer });

  assert.equal(alert.mock.calls.length, 0);
  assert.deepEqual(open.mock.calls, [[`http://127.0.0.1:4310/launch#n=${NONCE}`]]);
});

test('an old EADDRINUSE line in the log does not mislabel a later failure', async () => {
  const { configPath, config } = fixture();
  appendFileSync(config.log, 'Error: listen EADDRINUSE: address already in use 127.0.0.1:4310\n');
  const alert = vi.fn();

  await assert.rejects(
    launch({ configPath, open: vi.fn(async (_url: string) => {}), alert, spawnServer: failingSpawn(config, 'Error: something else\n'), startTimeoutMs: 300 }),
    /Duke stopped while starting\. Error: something else/,
  );
  assert.equal(alert.mock.calls[0][0], `Duke stopped while starting. Error: something else See ${config.log}.`);
});

test('a port clash alerts with the configured port', async () => {
  const { configPath, config } = fixture();
  const alert = vi.fn();

  await assert.rejects(
    launch({ configPath, open: vi.fn(async (_url: string) => {}), alert, spawnServer: failingSpawn(config, 'Error: listen EADDRINUSE: address already in use 127.0.0.1:4310\n'), startTimeoutMs: 300 }),
  );
  assert.equal(alert.mock.calls[0][0], 'Port 4310 is in use by another program or another Duke. Quit it, then click Duke again.');
});

test('a failed open alerts with a fixed message, with no URL or nonce', async () => {
  const { configPath, config } = fixture();
  await serve(config, PAIR);
  const alert = vi.fn();
  const open = vi.fn(async (url: string) => { throw new Error(`Command failed: /usr/bin/open ${url}`); });

  await assert.rejects(launch({ configPath, open, alert, spawnServer: vi.fn() }), new Error('Could not open Duke in your browser.'));
  assert.equal(open.mock.calls.length, 1);
  assert.deepEqual(alert.mock.calls, [['Could not open Duke in your browser.']]);
});

test('the URL reaches /usr/bin/open as one argv element', async () => {
  const url = `http://127.0.0.1:4310/launch#n=${NONCE}&x=$(touch /tmp/pwned)`;

  await openUrl(url);

  assert.equal(vi.mocked(execFile).mock.calls.length, 1);
  assert.equal(vi.mocked(execFile).mock.calls[0][0], '/usr/bin/open');
  assert.deepEqual(vi.mocked(execFile).mock.calls[0][1], [url]);
});
