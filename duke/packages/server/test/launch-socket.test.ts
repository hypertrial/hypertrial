import { afterEach, describe, expect, it, vi } from 'vitest';
import { execFileSync } from 'node:child_process';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, rmSync, statSync, symlinkSync } from 'node:fs';
import { createConnection } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { listenLaunchSocket, type LaunchSocket } from '../src/launch-socket';

const PAIR = '0123456789abcdef0123456789abcdef01234567';
const NONCE = 'n'.repeat(43);
// The pair's venv Python, which the real peer check runs.
const python = fileURLToPath(new URL('../../../../.venv/bin/python', import.meta.url));
const directories: string[] = [];
const handles: LaunchSocket[] = [];
afterEach(async () => {
  for (const handle of handles.splice(0)) await handle.close();
  for (const path of directories.splice(0)) rmSync(path, { recursive: true, force: true });
});

function temp() {
  const path = mkdtempSync(join(tmpdir(), 'duke-sock-'));
  directories.push(path);
  return path;
}

function control() {
  return { issueNonce: vi.fn(() => NONCE), shutdown: vi.fn(async () => {}) };
}

async function start(options: { peerUid?: (socket: import('node:net').Socket) => Promise<number> } = {}) {
  const path = join(temp(), 'run', 'launch.sock');
  const ctl = control();
  const handle = await listenLaunchSocket({ path, pairSha: PAIR, python, control: ctl, ...options });
  handles.push(handle);
  return { path, ctl };
}

// Sends raw text and resolves with whatever the server wrote before it closed the connection.
function ask(path: string, text: string) {
  return new Promise<string>(resolve => {
    const socket = createConnection(path);
    let data = '';
    socket.setEncoding('utf8');
    socket.on('data', chunk => { data += chunk; });
    socket.on('error', () => {});
    socket.on('close', () => resolve(data));
    socket.end(text);
  });
}

describe('launch socket', () => {
  it('creates run/ 0700 and the socket 0600', async () => {
    const { path } = await start();
    expect(statSync(join(path, '..')).mode & 0o777).toBe(0o700);
    expect(statSync(path).mode & 0o777).toBe(0o600);
  });

  it('refuses a run/ directory that is 0755', async () => {
    const root = temp();
    mkdirSync(join(root, 'run'), { mode: 0o700 });
    chmodSync(join(root, 'run'), 0o755);
    await expect(listenLaunchSocket({ path: join(root, 'run', 'launch.sock'), pairSha: PAIR, python, control: control() })).rejects.toThrow(/Unsafe/);
  });

  it('refuses a run/ directory that is group-writable', async () => {
    const root = temp();
    mkdirSync(join(root, 'run'), { mode: 0o700 });
    chmodSync(join(root, 'run'), 0o770);
    await expect(listenLaunchSocket({ path: join(root, 'run', 'launch.sock'), pairSha: PAIR, python, control: control() })).rejects.toThrow(/Unsafe/);
  });

  it('refuses a run/ directory owned by another user', async () => {
    const root = temp();
    mkdirSync(join(root, 'run'), { mode: 0o700 });
    // Changing the real owner needs root, so this process claims another uid for the ownership check only.
    const uid = process.getuid!();
    const spy = vi.spyOn(process as NodeJS.Process & { getuid: () => number }, 'getuid').mockReturnValue(uid + 1);
    try {
      await expect(listenLaunchSocket({ path: join(root, 'run', 'launch.sock'), pairSha: PAIR, python, control: control() })).rejects.toThrow(/Unsafe/);
    } finally {
      spy.mockRestore();
    }
  });

  it('refuses a run/ directory that is a symlink', async () => {
    const root = temp();
    const target = join(root, 'elsewhere');
    mkdirSync(target, { mode: 0o700 });
    symlinkSync(target, join(root, 'run'));
    await expect(listenLaunchSocket({ path: join(root, 'run', 'launch.sock'), pairSha: PAIR, python, control: control() })).rejects.toThrow(/Unsafe/);
  });

  it('refuses a socket path over 103 bytes', async () => {
    const path = join(temp(), 'x'.repeat(100), 'launch.sock');
    await expect(listenLaunchSocket({ path, pairSha: PAIR, python, control: control() })).rejects.toThrow(/103 bytes/);
  });

  it.skipIf(!existsSync(python))('replaces a stale socket file left by a dead process', async () => {
    const path = join(temp(), 'run', 'launch.sock');
    mkdirSync(join(path, '..'), { mode: 0o700 });
    // A bind without a close leaves the socket file behind, as a crashed server would.
    execFileSync(python, ['-I', '-c', 'import socket, sys; socket.socket(socket.AF_UNIX).bind(sys.argv[1])', path]);
    const ctl = control();
    const handle = await listenLaunchSocket({ path, pairSha: PAIR, python, control: ctl });
    handles.push(handle);
    expect(JSON.parse(await ask(path, '{"op":"nonce"}\n')).nonce).toBe(NONCE);
  });

  it('refuses a peer with a different uid, with EOF and no nonce', async () => {
    const { path, ctl } = await start({ peerUid: async () => process.getuid!() + 1 });
    expect(await ask(path, '{"op":"nonce"}\n')).toBe('');
    expect(ctl.issueNonce).not.toHaveBeenCalled();
  });

  it.skipIf(process.platform !== 'darwin' || !existsSync(python))('accepts this process with the real peer check', async () => {
    const { path, ctl } = await start();
    expect(JSON.parse(await ask(path, '{"op":"nonce"}\n'))).toEqual({ nonce: NONCE, pairSha: PAIR, expiresInMs: 15000 });
    expect(ctl.issueNonce).toHaveBeenCalledTimes(1);
  });

  it('answers nonce with what the issuer gives', async () => {
    const { path, ctl } = await start({ peerUid: async () => process.getuid!() });
    expect(JSON.parse(await ask(path, '{"op":"nonce"}\n'))).toEqual({ nonce: NONCE, pairSha: PAIR, expiresInMs: 15000 });
    expect(ctl.issueNonce).toHaveBeenCalledTimes(1);
  });

  it.each([
    ['text that is not JSON', 'not json\n'],
    ['an unknown op', '{"op":"reboot"}\n'],
    ['a JSON value without an op', '[1,2]\n'],
  ])('answers %s with an unknown request error', async (_name, line) => {
    const { path, ctl } = await start({ peerUid: async () => process.getuid!() });
    expect(JSON.parse(await ask(path, line))).toEqual({ error: 'unknown request' });
    expect(ctl.issueNonce).not.toHaveBeenCalled();
  });

  it('closes a line over 1 KiB without a reply', async () => {
    const { path, ctl } = await start({ peerUid: async () => process.getuid!() });
    expect(await ask(path, `{"op":"nonce","pad":"${'a'.repeat(1100)}"}\n`)).toBe('');
    expect(ctl.issueNonce).not.toHaveBeenCalled();
  });

  it('closes a connection that stays silent for 2 seconds', async () => {
    const { path } = await start({ peerUid: async () => process.getuid!() });
    // Holds the connection open without sending anything, so only the read timeout can close it.
    const started = Date.now();
    const closed = await new Promise<boolean>(resolve => {
      const socket = createConnection(path);
      socket.on('error', () => {});
      socket.on('close', () => resolve(true));
    });
    expect(closed).toBe(true);
    expect(Date.now() - started).toBeGreaterThanOrEqual(1900);
  }, 10_000);

  it('shuts down on request, then unlinks the socket', async () => {
    const { path, ctl } = await start({ peerUid: async () => process.getuid!() });
    expect(JSON.parse(await ask(path, '{"op":"shutdown"}\n'))).toEqual({ ok: true });
    await vi.waitFor(() => expect(existsSync(path)).toBe(false));
    expect(ctl.shutdown).toHaveBeenCalledTimes(1);
  });
});
