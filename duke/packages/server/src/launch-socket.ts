import { spawn } from 'node:child_process';
import { chmodSync, lstatSync, mkdirSync, rmSync, unlinkSync } from 'node:fs';
import { createServer, type Socket } from 'node:net';
import { dirname } from 'node:path';
import { SOCKET_PATH_MAX } from './config.js';

// Python reads the peer's xucred (LOCAL_PEERCRED; cr_uid is the uint32 at offset 4) from fd 3, the accepted socket.
const PEER_CHECK = 'import socket, struct\nprint(struct.unpack_from("I", socket.socket(fileno=3).getsockopt(0, 1, 76), 4)[0])';
const NONCE_TTL_MS = 15_000, FRAME_MAX = 1024, READ_TIMEOUT_MS = 2_000;

export interface LaunchControl {
  issueNonce(): string;
  shutdown(): Promise<void>;
}
export interface LaunchSocketOptions {
  path: string;
  pairSha: string;
  python: string;
  control: LaunchControl;
  // Injectable for tests. The default asks the pair's venv Python for the peer's uid.
  peerUid?: (socket: Socket) => Promise<number>;
}
export interface LaunchSocket { close(): Promise<void> }

function peerUidFromPython(python: string) {
  return (socket: Socket) => new Promise<number>((resolve, reject) => {
    const child = spawn(python, ['-I', '-c', PEER_CHECK], { stdio: ['ignore', 'pipe', 'ignore', socket] });
    const timer = setTimeout(() => child.kill('SIGKILL'), READ_TIMEOUT_MS);
    let out = '';
    child.stdout?.setEncoding('utf8').on('data', chunk => { out += chunk; });
    child.on('error', reject);
    child.on('close', code => {
      clearTimeout(timer);
      if (code === 0 && /^\d+$/.test(out.trim())) resolve(Number(out.trim()));
      else reject(new Error('The peer credential check failed.'));
    });
  });
}

// run/ is created 0700 when missing. An existing one must be a real, private directory owned by this user.
function prepareRunDir(dir: string) {
  try { mkdirSync(dir, { mode: 0o700 }); } catch (error) { if ((error as NodeJS.ErrnoException).code !== 'EEXIST') throw error; }
  const st = lstatSync(dir);
  if (!st.isDirectory() || st.isSymbolicLink() || st.uid !== process.getuid!() || (st.mode & 0o077) !== 0) throw new Error(`Unsafe launch socket directory: ${dir}`);
}

// Call only after the TCP listen on the port succeeds: owning the port proves no other Duke is live, so a stale socket is removed.
export async function listenLaunchSocket(options: LaunchSocketOptions): Promise<LaunchSocket> {
  const { path, pairSha, control, python } = options;
  const peerUid = options.peerUid ?? peerUidFromPython(python);
  if (Buffer.byteLength(path) > SOCKET_PATH_MAX) throw new Error(`The launch socket path is longer than ${SOCKET_PATH_MAX} bytes: ${path}`);
  prepareRunDir(dirname(path));
  const stale = lstatSync(path, { throwIfNoEntry: false });
  if (stale) {
    if (!stale.isSocket()) throw new Error(`${path} exists and is not a socket.`);
    unlinkSync(path);
  }

  const reply = (socket: Socket, body: object) => new Promise<void>(resolve => socket.end(`${JSON.stringify(body)}\n`, () => resolve()));
  const server = createServer({ pauseOnConnect: true }, socket => { void admit(socket); });
  const close = () => new Promise<void>(resolve => server.close(() => { rmSync(path, { force: true }); resolve(); }));

  async function admit(socket: Socket) {
    socket.on('error', () => socket.destroy());
    try {
      if ((await peerUid(socket)) !== process.getuid!()) return socket.destroy();
    } catch {
      return socket.destroy();
    }
    // Nothing is read from the connection until the peer check passes.
    let buf = Buffer.alloc(0);
    const timer = setTimeout(() => socket.destroy(), READ_TIMEOUT_MS);
    const onData = (chunk: Buffer) => {
      buf = Buffer.concat([buf, chunk]);
      const end = buf.indexOf(10);
      if (end < 0) { if (buf.length > FRAME_MAX) socket.destroy(); return; }
      clearTimeout(timer);
      socket.removeListener('data', onData);
      if (end > FRAME_MAX) return socket.destroy();
      respond(socket, buf.subarray(0, end).toString('utf8')).catch(() => socket.destroy());
    };
    socket.on('data', onData);
    socket.resume();
  }

  async function respond(socket: Socket, line: string) {
    let request: unknown;
    try { request = JSON.parse(line); } catch { request = undefined; }
    const op = typeof request === 'object' && request !== null ? (request as { op?: unknown }).op : undefined;
    if (op === 'nonce') return reply(socket, { nonce: control.issueNonce(), pairSha, expiresInMs: NONCE_TTL_MS });
    if (op === 'shutdown') {
      await reply(socket, { ok: true });
      socket.destroy();
      // The app stops first, so no new launch can reach a server that is still closing.
      await control.shutdown();
      await close();
      return;
    }
    return reply(socket, { error: 'unknown request' });
  }

  await new Promise<void>((resolve, reject) => {
    server.once('error', reject);
    server.listen(path, () => { server.removeListener('error', reject); resolve(); });
  });
  chmodSync(path, 0o600);
  return { close };
}
