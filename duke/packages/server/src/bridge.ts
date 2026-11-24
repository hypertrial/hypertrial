import { spawn, type ChildProcessWithoutNullStreams } from 'node:child_process';
import { EventEmitter } from 'node:events';
import { validateBridgeResult } from '@hypertrial/contracts';

export class MentatBridge extends EventEmitter {
  private process?: ChildProcessWithoutNullStreams;
  private next = 0;
  private pending = new Map<number, { resolve(value: any): void; reject(error: Error): void; timer: ReturnType<typeof setTimeout> }>();
  private ready?: Promise<void>;
  private buffer = '';
  constructor(private bin: string, private state: string, private dockerContext?: string) { super(); }
  async call(method: string, params: Record<string, unknown> = {}): Promise<any> {
    if (!this.ready) this.ready = this.connect();
    await this.ready;
    return validateBridgeResult(method, await this.send(method, params));
  }
  private async connect() {
    const child = spawn(this.bin, ['--state', this.state, ...(this.dockerContext ? ['--docker-context', this.dockerContext] : []), 'bridge', '--stdio'], { stdio: ['pipe', 'pipe', 'pipe'], env: { PATH: process.env.PATH, HOME: process.env.HOME, TMPDIR: process.env.TMPDIR, LANG: 'en_US.UTF-8' } });
    this.process = child; this.buffer = '';
    child.stdout.setEncoding('utf8'); child.stderr.resume();
    child.stdout.on('data', (chunk: string) => {
      this.buffer += chunk;
      if (Buffer.byteLength(this.buffer) > 8 * 1024 * 1024) { this.fail(new Error('Mentat protocol frame exceeds 8 MiB')); return; }
      let index: number;
      while ((index = this.buffer.indexOf('\n')) >= 0) {
        const line = this.buffer.slice(0, index); this.buffer = this.buffer.slice(index + 1);
        if (!line.trim()) continue;
        try {
          const message = JSON.parse(line);
          if (typeof message !== 'object' || !message) throw new Error('Invalid protocol envelope');
          if (typeof message.method === 'string' && !('id' in message)) { this.emit(message.method, message.params); continue; }
          const pending = this.pending.get(message.id);
          if (!pending || (!('result' in message) && !message.error)) throw new Error('Unexpected Mentat response');
          clearTimeout(pending.timer); this.pending.delete(message.id);
          if (message.error) pending.reject(new Error(String(message.error.message || 'Mentat request failed'))); else pending.resolve(message.result);
        } catch { this.fail(new Error('Mentat sent malformed or unexpected protocol data')); return; }
      }
    });
    child.on('error', error => { if (this.process === child) this.fail(error); });
    child.on('exit', () => { if (this.process === child) this.fail(new Error('Mentat bridge disconnected; pending decisions are invalid')); });
    try {
      const hello = await this.send('initialize', { version: 1 });
      if (hello?.version !== 1 || !Array.isArray(hello.capabilities)) throw new Error('Mentat bridge v1 is required. Install the bridge-enabled Mentat checkout.');
    } catch (error) { this.fail(error as Error); throw error; }
  }
  private send(method: string, params: Record<string, unknown>): Promise<any> {
    if (!this.process) return Promise.reject(new Error('Mentat bridge is disconnected.'));
    const id = ++this.next;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => { this.pending.delete(id); reject(new Error(`Mentat ${method} timed out; do not replay an uncertain decision.`)); }, 30000);
      this.pending.set(id, { resolve, reject, timer });
      this.process?.stdin.write(JSON.stringify({ id, method, params }) + '\n', error => { if (error) this.fail(error); });
    });
  }
  private fail(error: Error) {
    const child = this.process; this.process = undefined; this.ready = undefined;
    for (const pending of this.pending.values()) { clearTimeout(pending.timer); pending.reject(error); }
    this.pending.clear();
    this.emit('disconnected', error.message);
    if (child && !child.killed) child.kill('SIGTERM');
  }
  close() { this.fail(new Error('Mentat bridge closed')); }
}
