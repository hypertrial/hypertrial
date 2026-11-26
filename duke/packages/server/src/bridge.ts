import { spawn, type ChildProcessWithoutNullStreams } from 'node:child_process';
import { EventEmitter } from 'node:events';
import { validateBridgeResult } from '@hypertrial/contracts';

const requiredCapabilities = [
  'initialize', 'project.inspect', 'approval.prepare', 'approval.commit',
  'verification.start', 'verification.cancel', 'operation.get', 'runs.get',
  'evidence.export', 'evidence.compare', 'acceptance.prepare', 'acceptance.commit',
];

export class MentatBridge extends EventEmitter {
  private process?: ChildProcessWithoutNullStreams;
  private next = 0;
  private pending = new Map<number, { resolve(value: any): void; reject(error: Error): void; timer: ReturnType<typeof setTimeout> }>();
  private timedOut = new Set<number>();
  private ready?: Promise<any>;
  private buffer = '';
  private capabilities?: Set<string>;
  constructor(private bin: string, private state: string, private dockerContext?: string) { super(); }
  supports(...methods: string[]) { return !!this.capabilities && methods.every(method => this.capabilities!.has(method)); }
  async call(method: string, params: Record<string, unknown> = {}): Promise<any> {
    if (!this.ready) this.ready = this.connect();
    const hello = await this.ready;
    if (method === 'initialize') return hello;
    if (method.startsWith('reviewDecision.') && !['reviewDecision.prepare', 'reviewDecision.commit', 'reviewDecision.get'].every(capability => hello.capabilities.includes(capability))) throw new Error('Mentat does not support review decisions.');
    return validateBridgeResult(method, await this.send(method, params));
  }
  private async connect() {
    const child = spawn(this.bin, ['--state', this.state, ...(this.dockerContext ? ['--docker-context', this.dockerContext] : []), 'bridge', '--stdio'], { stdio: ['pipe', 'pipe', 'pipe'], env: { PATH: process.env.PATH, HOME: process.env.HOME, TMPDIR: process.env.TMPDIR, LANG: 'en_US.UTF-8' } });
    this.process = child; this.buffer = '';
    child.stdout.setEncoding('utf8'); child.stderr.resume();
    child.stdout.on('data', (chunk: string) => {
      if (this.process !== child) return;
      this.buffer += chunk;
      if (Buffer.byteLength(this.buffer) > 8 * 1024 * 1024) { this.fail(new Error('Mentat protocol frame exceeds 8 MiB')); return; }
      let index: number;
      while ((index = this.buffer.indexOf('\n')) >= 0) {
        if (this.process !== child) return;
        const line = this.buffer.slice(0, index); this.buffer = this.buffer.slice(index + 1);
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
          if (message.error) pending.reject(new Error(String(message.error.message || 'Mentat request failed'))); else pending.resolve(message.result);
        } catch { if (this.process === child) this.fail(new Error('Mentat sent malformed or unexpected protocol data')); return; }
      }
    });
    child.on('error', error => { if (this.process === child) this.fail(error); });
    child.on('exit', () => { if (this.process === child) this.fail(new Error('Mentat bridge disconnected; pending decisions are invalid')); });
    try {
      let hello: { version: number; capabilities: string[]; instanceId: string };
      const response = await this.send('initialize', { version: 1 });
      if (this.process !== child) throw new Error('Mentat bridge disconnected during initialization');
      try { hello = validateBridgeResult('initialize', response); }
      catch { throw new Error('Mentat bridge returned an invalid v1 initialize response. Install the bridge-enabled Mentat build.'); }
      if (!hello.instanceId.trim()) throw new Error('Mentat bridge returned an invalid instanceId. Install the bridge-enabled Mentat build.');
      const missing = requiredCapabilities.filter(method => !hello.capabilities.includes(method));
      if (missing.length) throw new Error(`Mentat bridge is missing required capabilities: ${missing.join(', ')}.`);
      if (this.process !== child) throw new Error('Mentat bridge disconnected during initialization.');
      this.capabilities = new Set(hello.capabilities);
      this.emit('connected');
      return hello;
    } catch (error) { if (this.process === child) this.fail(error as Error); throw error; }
  }
  private send(method: string, params: Record<string, unknown>): Promise<any> {
    const child = this.process;
    if (!child) return Promise.reject(new Error('Mentat bridge is disconnected.'));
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
  private fail(error: Error) {
    const child = this.process; this.process = undefined; this.ready = undefined; this.capabilities = undefined;
    for (const pending of this.pending.values()) { clearTimeout(pending.timer); pending.reject(error); }
    this.pending.clear(); this.timedOut.clear();
    this.emit('disconnected', error.message);
    if (child && !child.killed) child.kill('SIGTERM');
  }
  close() { this.fail(new Error('Mentat bridge closed')); }
}
