import { execFileSync, spawn, type ChildProcessWithoutNullStreams } from 'node:child_process';
import { EventEmitter } from 'node:events';
import { existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { mentatPinSchema, validateBridgeResult, type MentatPin } from '@hypertrial/contracts';

// The repository's uv environment (`uv sync --locked` at the root). Development runs this Mentat build.
export const inTreeMentat = fileURLToPath(new URL('../../../../.venv/bin/mentat', import.meta.url));

// The identity an executable reports for itself with `mentat --version --json`.
export function mentatIdentity(bin: string): MentatPin {
  let output: string;
  try {
    output = execFileSync(bin, ['--version', '--json'], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 20_000 });
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ETIMEDOUT') throw new Error(`${bin} did not report its identity within 20 seconds.`);
    throw error;
  }
  const report = JSON.parse(output);
  const pin = mentatPinSchema.safeParse({ version: report.version, packageDigest: report.packageDigest });
  if (!pin.success) throw new Error(`${bin} did not report a Mentat version and a SHA-256 packageDigest.`);
  return pin.data;
}

// The exact pair: Duke expects the identity of the in-tree Mentat build. Read on every call, so a rebuilt build is seen without restarting Duke.
export function expectedMentatPin(tree = inTreeMentat): MentatPin {
  if (!existsSync(tree)) throw new Error('The in-tree Mentat build is missing at .venv/bin/mentat. Run `uv sync --locked` at the repository root.');
  return mentatIdentity(tree);
}
/** A definite Mentat refusal. Its code distinguishes it from a lost reply. */
// A runner `conflict` names the operation already in progress.
export class MentatError extends Error { constructor(message: string, public code: string, public operationId?: string) { super(message); } }
/** The request was never written to Mentat, so Mentat cannot have recorded it. */
export class MentatNotSent extends Error {}

// The spec's frame limit for one newline-delimited message.
const MAX_FRAME_BYTES = 1024 * 1024;

export class MentatBridge extends EventEmitter {
  private process?: ChildProcessWithoutNullStreams;
  private next = 0;
  private pending = new Map<number, { resolve(value: any): void; reject(error: Error): void; timer: ReturnType<typeof setTimeout> }>();
  private timedOut = new Set<number>();
  private ready?: Promise<any>;
  private buffer = '';
  // Bytes of the unfinished frame, counted once per chunk and once per consumed line.
  private pendingBytes = 0;
  private closed = false;
  constructor(private bin: string, private state: string, private pin: () => MentatPin = expectedMentatPin) { super(); }
  async call(method: string, params: Record<string, unknown> = {}): Promise<any> {
    if (this.closed) throw new MentatNotSent('Mentat bridge is closed.');
    if (!this.ready) {
      const ready = this.connect();
      this.ready = ready;
      ready.catch(() => { if (this.ready === ready) this.ready = undefined; });
    }
    let hello: any;
    try { hello = await this.ready; } catch (error) { throw new MentatNotSent((error as Error).message); }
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
        if (size > MAX_FRAME_BYTES) { this.fail(new Error('Mentat protocol frame exceeds 1 MiB')); return; }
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
            throw new Error('Unexpected Mentat response');
          }
          if (!('result' in message) && !message.error) throw new Error('Unexpected Mentat response');
          clearTimeout(pending.timer); this.pending.delete(message.id);
          if (message.error) pending.reject(new MentatError(String(message.error.message || 'Mentat request failed'), String(message.error.code), typeof message.error.operationId === 'string' ? message.error.operationId : undefined)); else pending.resolve(message.result);
        } catch { if (this.process === child) this.fail(new Error('Mentat sent malformed or unexpected protocol data')); return; }
      }
      if (this.pendingBytes > MAX_FRAME_BYTES) this.fail(new Error('Mentat protocol frame exceeds 1 MiB'));
    });
    child.on('error', error => { if (this.process === child) this.fail(error); });
    // A child that exits mid-write raises EPIPE here; without a listener it would crash the server.
    child.stdin.on('error', error => { if (this.process === child) this.fail(error); });
    child.on('exit', () => { if (this.process === child) this.fail(new Error('Mentat bridge disconnected before replying.')); });
    try {
      const response = await this.send('initialize', { protocol: 2 });
      if (this.process !== child) throw new Error('Mentat bridge disconnected during initialization');
      let hello: { instanceId: string; mentat: MentatPin };
      try { hello = validateBridgeResult('initialize', response); }
      catch { throw new Error('Mentat bridge returned an invalid protocol 2 initialize response. Use a bridge-enabled Mentat build.'); }
      if (hello.mentat.version !== pin.version || hello.mentat.packageDigest !== pin.packageDigest) {
        throw new Error(`Mentat bridge is not the paired build. Duke expects Mentat ${pin.version} (${pin.packageDigest}), but the bridge reports ${hello.mentat.version} (${hello.mentat.packageDigest}). Start the in-tree build (uv sync --locked at the repository root).`);
      }
      if (this.process !== child) throw new Error('Mentat bridge disconnected during initialization.');
      this.emit('connected');
      return hello;
    } catch (error) { if (this.process === child) this.fail(error as Error); throw error; }
  }
  private send(method: string, params: Record<string, unknown>): Promise<any> {
    const child = this.process;
    if (!child) return Promise.reject(new MentatNotSent('Mentat bridge is disconnected.'));
    const id = ++this.next;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id); this.timedOut.add(id);
        reject(new Error(`Mentat ${method} timed out; do not replay an uncertain decision.`));
        if (this.timedOut.size > 1024) this.fail(new Error('Mentat bridge has too many unanswered timed-out requests'));
      }, 30000);
      this.pending.set(id, { resolve, reject, timer });
      child.stdin.write(JSON.stringify({ id, method, params }) + '\n', error => { if (error && this.process === child) this.fail(error); });
    });
  }
  private fail(error: Error): Promise<void> {
    const child = this.process; this.process = undefined; this.ready = undefined;
    for (const pending of this.pending.values()) { clearTimeout(pending.timer); pending.reject(error); }
    this.pending.clear(); this.timedOut.clear();
    this.emit('disconnected', error.message);
    return child ? this.stop(child) : Promise.resolve();
  }
  // Ends stdin first so the bridge can stop its own runner child. It is signalled only if it has not exited within 3 s, and killed 2 s after that.
  private stop(child: ChildProcessWithoutNullStreams): Promise<void> {
    // A child that never spawned (no pid) emits no exit, so there is nothing to wait for.
    if (child.pid === undefined || child.exitCode !== null || child.signalCode !== null) return Promise.resolve();
    return new Promise(resolve => {
      const term = setTimeout(() => child.kill('SIGTERM'), 3000);
      const kill = setTimeout(() => { child.kill('SIGKILL'); resolve(); }, 5000);
      child.once('exit', () => { clearTimeout(term); clearTimeout(kill); resolve(); });
      child.stdin.end();
    });
  }
  async close() { this.closed = true; await this.fail(new Error('Mentat bridge closed')); }
}
