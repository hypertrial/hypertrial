import { execFile, type ChildProcess } from 'node:child_process';
import { EventEmitter } from 'node:events';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, test, vi } from 'vitest';
import assert from 'node:assert/strict';
import { loadConfig, type DukeConfig } from '../../packages/server/src/config.js';
import { launch, openUrl } from '../../packages/server/src/launch.js';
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

test('the URL reaches /usr/bin/open as one argv element', async () => {
  const url = `http://127.0.0.1:4310/launch#n=${NONCE}&x=$(touch /tmp/pwned)`;

  await openUrl(url);

  assert.equal(vi.mocked(execFile).mock.calls.length, 1);
  assert.equal(vi.mocked(execFile).mock.calls[0][0], '/usr/bin/open');
  assert.deepEqual(vi.mocked(execFile).mock.calls[0][1], [url]);
});
