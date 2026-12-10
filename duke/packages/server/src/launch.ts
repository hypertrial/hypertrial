import { execFile, spawn, type ChildProcess } from 'node:child_process';
import { closeSync, openSync, readFileSync, statSync } from 'node:fs';
import { connect } from 'node:net';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { loadConfig, type DukeConfig } from './config.js';

const READ_TIMEOUT_MS = 2_000, SHUTDOWN_WAIT_MS = 10_000, POLL_MS = 100;
const START_TIMEOUT_MS = 30_000;

export interface NonceReply { nonce: string; pairSha: string; expiresInMs: number }
export interface LaunchDeps {
  configPath: string;
  open(url: string): Promise<void>;
  alert(message: string): void;
  spawnServer(config: DukeConfig): ChildProcess;
  startTimeoutMs?: number;
}

function request(socket: string, body: object) {
  return new Promise<Record<string, unknown>>((resolve, reject) => {
    const conn = connect(socket);
    let text = '';
    const timer = setTimeout(() => conn.destroy(new Error('The launch socket did not answer.')), READ_TIMEOUT_MS);
    conn.setEncoding('utf8');
    conn.on('connect', () => conn.write(`${JSON.stringify(body)}\n`));
    conn.on('data', chunk => { text += chunk; });
    conn.on('error', reject);
    conn.on('close', () => {
      clearTimeout(timer);
      try { resolve(JSON.parse(text)); } catch { reject(new Error('The launch socket sent a reply that is not JSON.')); }
    });
  });
}

const isNotRunning = (error: unknown) => ['ENOENT', 'ECONNREFUSED'].includes((error as NodeJS.ErrnoException).code ?? '');
const sleep = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));

// Resolves true while something accepts connections on the socket.
function isListening(socket: string) {
  return new Promise<boolean>(resolve => {
    const conn = connect(socket);
    conn.once('connect', () => { conn.destroy(); resolve(true); });
    conn.once('error', () => resolve(false));
  });
}

// Undefined means no server is listening. A server on another pair is shut down first, so the caller starts the right one.
export async function requestNonce(socket: string, pairSha: string): Promise<NonceReply | undefined> {
  let reply: Record<string, unknown>;
  try { reply = await request(socket, { op: 'nonce' }); } catch (error) { if (isNotRunning(error)) return undefined; throw error; }
  if (typeof reply.nonce !== 'string' || typeof reply.pairSha !== 'string') throw new Error('The launch socket sent a reply without a nonce.');
  if (reply.pairSha === pairSha) return reply as unknown as NonceReply;
  await stopDuke(socket);
  return undefined;
}

// Asks the server on this socket to shut down and waits until it has. False means none was running.
export async function stopDuke(socket: string): Promise<boolean> {
  try { await request(socket, { op: 'shutdown' }); } catch (error) { if (isNotRunning(error)) return false; throw error; }
  const deadline = Date.now() + SHUTDOWN_WAIT_MS;
  while (await isListening(socket)) {
    if (Date.now() >= deadline) throw new Error(`Duke did not stop within ${SHUTDOWN_WAIT_MS / 1000} s.`);
    await sleep(POLL_MS);
  }
  return true;
}

// Polls until a server for this config answers. A child that exited early does not fail it: another click may be
// starting the server, so `startFailed` is asked only at the deadline, and its message (if any) is the alert.
export async function awaitNonce(config: DukeConfig, timeoutMs: number, startFailed: () => string | undefined = () => undefined): Promise<NonceReply> {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    try {
      const reply = await requestNonce(config.socket, config.pairSha);
      if (reply) return reply;
    } catch { /* the socket may not be ready yet; the deadline below bounds the retries */ }
    if (Date.now() >= deadline) throw new Error(startFailed() ?? `Duke did not answer on ${config.socket} within ${timeoutMs / 1000} s.`);
    await sleep(POLL_MS);
  }
}

// Bytes already in the log. A start's failure is read only from what it writes after this point.
const logSize = (log: string) => statSync(log, { throwIfNoEntry: false })?.size ?? 0;

function startFailure(config: DukeConfig, from: number) {
  let tail = '';
  try { tail = readFileSync(config.log).subarray(from).toString('utf8'); } catch { /* no log yet */ }
  if (tail.includes('EADDRINUSE')) return `Port ${config.port} is in use by another program or another Duke. Quit it, then click Duke again.`;
  const last = tail.split('\n').filter(line => line.trim()).pop();
  return `Duke stopped while starting.${last ? ` ${last}` : ''} See ${config.log}.`;
}

export async function launch(deps: LaunchDeps): Promise<void> {
  try {
    const config = loadConfig(deps.configPath);
    let reply = await requestNonce(config.socket, config.pairSha);
    if (!reply) {
      let exited = false;
      const logOffset = logSize(config.log);
      const child = deps.spawnServer(config);
      child.once('error', () => { exited = true; });
      child.once('exit', () => { exited = true; });
      reply = await awaitNonce(config, deps.startTimeoutMs ?? START_TIMEOUT_MS, () => exited ? startFailure(config, logOffset) : undefined);
    }
    // The URL and nonce stay out of the alert: a failed open rejects with this fixed message only.
    await deps.open(`${config.origin}/launch#n=${reply.nonce}`).catch(() => { throw new Error('Could not open Duke in your browser.'); });
  } catch (error) {
    deps.alert((error as Error).message);
    throw error;
  }
}

// The argv form keeps the URL out of any shell.
export function openUrl(url: string) {
  return new Promise<void>((resolve, reject) => {
    execFile('/usr/bin/open', [url], error => (error ? reject(error) : resolve()));
  });
}

function alertUser(message: string) {
  execFile('/usr/bin/osascript', ['-e', 'on run argv', '-e', 'display alert "Duke" message (item 1 of argv)', '-e', 'end run', message], () => {});
}

// Detached so the server outlives the launcher. Its output goes to the log.
export function spawnDuke(config: DukeConfig) {
  const log = openSync(config.log, 'a', 0o600);
  try {
    const child = spawn(join(config.env, 'bin', 'node'), ['--import', 'tsx', 'packages/server/src/main.ts', join(config.root, 'config.json')], {
      cwd: join(config.env, 'src', 'duke'), detached: true, stdio: ['ignore', log, log],
      env: { PATH: `${join(config.env, 'bin')}:/usr/bin:/bin:/usr/sbin:/sbin`, HOME: process.env.HOME ?? '', TMPDIR: process.env.TMPDIR ?? '', LANG: 'en_US.UTF-8' },
    });
    child.unref();
    return child;
  } finally {
    closeSync(log);
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  launch({ configPath: process.argv[2] ?? '', open: openUrl, alert: alertUser, spawnServer: spawnDuke })
    .catch(() => { process.exitCode = 1; });
}
