import { execFileSync, spawn, type ChildProcessWithoutNullStreams } from 'node:child_process';
import { EventEmitter } from 'node:events';
import { existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { corePinSchema, validateBridgeResult, type CorePin } from '@hypertrial/contracts';

// The repository's uv environment (`uv sync --locked` at the root). Development runs this Hypertrial build.
export const inTreeCore = fileURLToPath(new URL('../../../../.venv/bin/hypertrial', import.meta.url));

// The identity an executable reports for itself with `hypertrial --version --json`.
export function coreIdentity(bin: string): CorePin {
  let output: string;
  try {
    output = execFileSync(bin, ['--version', '--json'], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 20_000 });
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ETIMEDOUT') throw new Error(`${bin} did not report its identity within 20 seconds.`);
    throw error;
  }
  const report = JSON.parse(output);
  const pin = corePinSchema.safeParse({ version: report.version, packageDigest: report.packageDigest });
  if (!pin.success) throw new Error(`${bin} did not report a Hypertrial version and a SHA-256 packageDigest.`);
  return pin.data;
}

// The exact pair: Duke expects the identity of the in-tree Hypertrial build. Read once per process and tree, since running `--version` on every connect blocks the event loop.
const pinCache = new Map<string, CorePin>();
export function expectedCorePin(tree = inTreeCore): CorePin {
  if (!existsSync(tree)) throw new Error('The in-tree Hypertrial build is missing at .venv/bin/hypertrial. Run `uv sync --locked` at the repository root.');
  let pin = pinCache.get(tree);
  if (!pin) { pin = coreIdentity(tree); pinCache.set(tree, pin); }
  return pin;
}
/** A definite Hypertrial refusal. Its code distinguishes it from a lost reply. */
// A runner `conflict` names the operation already in progress.
export class CoreError extends Error { constructor(message: string, public code: string, public operationId?: string, public auditId?: string) { super(message); } }
/** The request was never written to Hypertrial, so Hypertrial cannot have recorded it. */
export class CoreNotSent extends Error {}

// The spec's frame limit for one newline-delimited message.
const MAX_FRAME_BYTES = 1024 * 1024;
// After a failed connect, calls fail fast for this long instead of spawning the bridge again.
const RECONNECT_BACKOFF_MS = 5000;

export class CoreBridge extends EventEmitter {
  private process?: ChildProcessWithoutNullStreams;
  private next = 0;
  private pending = new Map<number, { resolve(value: any): void; reject(error: Error): void; timer: ReturnType<typeof setTimeout> }>();
  private timedOut = new Set<number>();
  private ready?: Promise<any>;
  private buffer = '';
  // Bytes of the unfinished frame, counted once per chunk and once per consumed line.
  private pendingBytes = 0;
  private closed = false;
  private retryAt = 0;
  // Children that failed or closed and are still stopping; close() waits for each.
  private stops = new Set<Promise<void>>();
  constructor(private bin: string, private state: string, private pin: () => CorePin = expectedCorePin) { super(); }
  async call(method: string, params: Record<string, unknown> = {}): Promise<any> {
    if (this.closed) throw new CoreNotSent('Hypertrial bridge is closed.');
    if (!this.ready) {
      if (Date.now() < this.retryAt) throw new CoreNotSent('Hypertrial is not available yet. Try again in a moment.');
      const ready = this.connect();
      this.ready = ready;
      ready.catch(() => { if (this.ready === ready) this.ready = undefined; this.retryAt = Date.now() + RECONNECT_BACKOFF_MS; });
    }
    let hello: any;
    try { hello = await this.ready; } catch (error) { throw new CoreNotSent((error as Error).message); }
    if (method === 'initialize') return hello;
    return validateBridgeResult(method, await this.send(method, params));
  }
  private async connect() {
    const pin = this.pin();
    const child = spawn(this.bin, ['--state', this.state, 'bridge', '--stdio'], { stdio: ['pipe', 'pipe', 'pipe'], env: { PATH: process.env.PATH, HOME: process.env.HOME, TMPDIR: process.env.TMPDIR, LANG: 'en_US.UTF-8' } });
    this.process = child; this.buffer = ''; this.pendingBytes = 0;
    child.stdout.setEncoding('utf8'); child.stderr.resume();
    child.stdout.on('data', (chunk: string) => {
      if (this.process !== child) return;
      this.buffer += chunk; this.pendingBytes += Buffer.byteLength(chunk);
      let index: number;
      while ((index = this.buffer.indexOf('\n')) >= 0) {
        if (this.process !== child) return;
        const line = this.buffer.slice(0, index); this.buffer = this.buffer.slice(index + 1);
        const size = Buffer.byteLength(line) + 1; this.pendingBytes -= size;
        if (size > MAX_FRAME_BYTES) { this.fail(new Error('Hypertrial protocol frame exceeds 1 MiB')); return; }
        if (!line.trim()) continue;
        try {
          const message = JSON.parse(line);
          if (typeof message !== 'object' || !message) throw new Error('Invalid protocol envelope');
          if (typeof message.method === 'string' && !('id' in message)) { this.emit(message.method, message.params); continue; }
          const pending = this.pending.get(message.id);
          if (!pending) {
            const validResult = 'result' in message && !('error' in message);
            const validError = !('result' in message) && message.error && typeof message.error === 'object' && !Array.isArray(message.error) && typeof message.error.code === 'string' && typeof message.error.message === 'string';
            if (!('method' in message) && (validResult || validError) && this.timedOut.delete(message.id)) continue;
            throw new Error('Unexpected Hypertrial response');
          }
          if (!('result' in message) && !message.error) throw new Error('Unexpected Hypertrial response');
          clearTimeout(pending.timer); this.pending.delete(message.id);
          if (message.error) pending.reject(new CoreError(String(message.error.message || 'Hypertrial request failed'), String(message.error.code), typeof message.error.operationId === 'string' ? message.error.operationId : undefined, typeof message.error.auditId === 'string' ? message.error.auditId : undefined)); else pending.resolve(message.result);
        } catch { if (this.process === child) this.fail(new Error('Hypertrial sent malformed or unexpected protocol data')); return; }
      }
      if (this.pendingBytes > MAX_FRAME_BYTES) this.fail(new Error('Hypertrial protocol frame exceeds 1 MiB'));
    });
    child.on('error', error => { if (this.process === child) this.fail(error); });
    // A child that exits mid-write raises EPIPE here; without a listener it would crash the server.
    child.stdin.on('error', error => { if (this.process === child) this.fail(error); });
    child.on('exit', () => { if (this.process === child) this.fail(new Error('Hypertrial bridge disconnected before replying.')); });
    try {
      const response = await this.send('initialize', { protocol: 3 });
      if (this.process !== child) throw new Error('Hypertrial bridge disconnected during initialization');
      let hello: { instanceId: string; core: CorePin };
      try { hello = validateBridgeResult('initialize', response); }
      catch { throw new Error('Hypertrial bridge returned an invalid protocol 3 initialize response. Use a bridge-enabled Hypertrial build.'); }
      if (hello.core.version !== pin.version || hello.core.packageDigest !== pin.packageDigest) {
        throw new Error(`Hypertrial bridge is not the paired build. Duke expects Hypertrial ${pin.version} (${pin.packageDigest}), but the bridge reports ${hello.core.version} (${hello.core.packageDigest}). Start the in-tree build (uv sync --locked at the repository root).`);
      }
      if (this.process !== child) throw new Error('Hypertrial bridge disconnected during initialization.');
      this.emit('connected');
      return hello;
    } catch (error) { if (this.process === child) this.fail(error as Error); throw error; }
  }
  private send(method: string, params: Record<string, unknown>): Promise<any> {
    const child = this.process;
    if (!child) return Promise.reject(new CoreNotSent('Hypertrial bridge is disconnected.'));
    const id = ++this.next;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id); this.timedOut.add(id);
        reject(new Error(`Hypertrial ${method} timed out; do not replay an uncertain decision.`));
        if (this.timedOut.size > 1024) this.fail(new Error('Hypertrial bridge has too many unanswered timed-out requests'));
      }, 30000);
      this.pending.set(id, { resolve, reject, timer });
      child.stdin.write(JSON.stringify({ id, method, params }) + '\n', error => { if (error && this.process === child) this.fail(error); });
    });
  }
  private fail(error: Error): void {
    const child = this.process; this.process = undefined; this.ready = undefined;
    for (const pending of this.pending.values()) { clearTimeout(pending.timer); pending.reject(error); }
    this.pending.clear(); this.timedOut.clear();
    this.emit('disconnected', error.message);
    if (!child) return;
    // Tracked until it exits, so close() awaits every child still stopping, and a failed stop stays reported there.
    const stopped = this.stop(child);
    this.stops.add(stopped);
    stopped.then(() => this.stops.delete(stopped), () => undefined);
  }
  // Ends stdin first so the bridge can stop its own runner child. It is signalled if it has not exited within 3 s, and SIGKILLed 5 s after that signal, so it outlives the bridge's own 2 s join. Rejects if it still has not exited 1 s after SIGKILL.
  private stop(child: ChildProcessWithoutNullStreams): Promise<void> {
    // A child that never spawned (no pid) emits no exit, so there is nothing to wait for.
    if (child.pid === undefined || child.exitCode !== null || child.signalCode !== null) return Promise.resolve();
    return new Promise((resolve, reject) => {
      let kill: ReturnType<typeof setTimeout> | undefined, force: ReturnType<typeof setTimeout> | undefined;
      const term = setTimeout(() => {
        child.kill('SIGTERM');
        kill = setTimeout(() => {
          child.kill('SIGKILL');
          force = setTimeout(() => reject(new Error('Hypertrial bridge did not exit after SIGKILL.')), 1000);
        }, 5000);
      }, 3000);
      child.once('exit', () => { clearTimeout(term); clearTimeout(kill); clearTimeout(force); resolve(); });
      child.stdin.end();
    });
  }
  // Idempotent. Every call awaits the same shutdown: the current child and any still stopping from an earlier failure. Rejects if a child has not exited after SIGKILL.
  private closing?: Promise<void>;
  close(): Promise<void> {
    this.closed = true;
    this.closing ??= (async () => { this.fail(new Error('Hypertrial bridge closed')); await Promise.all(this.stops); })();
    return this.closing;
  }
}
