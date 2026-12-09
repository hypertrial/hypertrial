import { execFile } from 'node:child_process';
import { constants, existsSync } from 'node:fs';
import { access, chmod, mkdir, mkdtemp, readFile, realpath, rm, writeFile } from 'node:fs/promises';
import { createConnection, createServer } from 'node:net';
import { homedir, tmpdir } from 'node:os';
import { delimiter, dirname, isAbsolute, join, resolve } from 'node:path';
import { promisify } from 'node:util';
import { randomBytes, randomUUID } from 'node:crypto';
import { query as sdkQuery } from '@anthropic-ai/claude-agent-sdk';
import type { CanUseTool, EffortLevel, Options as SdkOptions, PermissionResult, PreToolUseHookInput, Query, SDKMessage, SDKResultMessage, SDKUserMessage } from '@anthropic-ai/claude-agent-sdk';
import type { Model } from '@hypertrial/contracts';

const exec = promisify(execFile);
const MAX_OUTPUT = 12_000;
const MAX_TURN_OUTPUT = 200_000;
const MODEL = 'claude-haiku-5-5';
const SDK_VERSION = '0.3.337';
const MODELS: Model[] = [{ id: MODEL, name: 'Claude Haiku 5.5', efforts: ['xhigh'], defaultEffort: 'xhigh' }];
// shortcut: a longer CLAUDE_CODE_TMPDIR silently falls back to /tmp/claude-<uid>, so the base must stay short. 64 bytes is a conservative guess below the 104-byte AF_UNIX limit, not measured; upgrade if the CLI's socket names change.
const MAX_TEMP_DIR_BYTES = 64;
// Every SDK tool outside Bash, Read, Write, Edit and AskUserQuestion, per the spec's required configuration.
const DISALLOWED_TOOLS = ['WebFetch', 'WebSearch', 'Task', 'Agent', 'Monitor', 'CronCreate', 'CronDelete', 'CronList', 'Workflow', 'EnterWorktree', 'ExitWorktree', 'SendMessage', 'PushNotification', 'Skill', 'DesignSync', 'NotebookEdit', 'RemoteTrigger', 'ScheduleWakeup', 'ListAgents', 'ReportFindings', 'TaskStop', 'ToolSearch', 'EnterPlanMode', 'ExitPlanMode'];

type Question = { question: string; header?: string; options?: { label: string }[] };
type Options = { cwd: string; dataDir: string; threadId?: string; model: string; effort: string; onIdentity?: (identity: { threadId: string }) => void; onMessage: (message: { role: 'assistant' | 'tool' | 'system'; text: string; toolName?: string }) => void; onRequest: (r: { id: string; kind: 'question'; title: string; detail: string; canApprove: boolean; options?: { id: string; label: string }[]; questions: { id: string; question: string; options?: { id: string; label: string }[] }[] }) => void; onCompleted: (result: { status: 'completed' | 'interrupted' | 'failed'; error?: string; tokens?: number }) => void };
type Ready = { ok: boolean; detail: string };
type Inspection = { models: Model[]; authenticated: boolean; version: string; sandboxSupported: boolean; detail: string };
type TaskPaths = { cwd: string; gitDir: string; dataDir: string; home: string; config: string; tmp: string; helper: string };

const quote = (value: string) => `'${value.replaceAll("'", "'\\''")}'`;
const within = (path: string, root: string) => path === root || path.startsWith(root + '/');

async function findAnt(): Promise<string> {
  for (const dir of (process.env.PATH || '').split(delimiter)) {
    if (!isAbsolute(dir)) continue;
    const executable = join(dir, 'ant');
    try { await access(executable, constants.X_OK); return executable; } catch { /* try the next PATH entry */ }
  }
  throw new Error('ant executable not found on PATH');
}

// `ant auth status` lists credentials in a block headed "Credentials"; the signed-in profile is marked "(active)".
export function signedIn(status: string): boolean {
  const lines = status.split('\n');
  const start = lines.findIndex(line => line.trim() === 'Credentials');
  if (start < 0) return false;
  for (const line of lines.slice(start + 1)) {
    if (line.trim() === '') break;
    if (/^\s*\(active\)/.test(line)) return true;
  }
  return false;
}

// The helper holds no token: the CLI runs it on its TTL and after a 401, and it prints the token to the CLI only.
async function writeHelper(dataDir: string, ant: string): Promise<string> {
  const path = join(dataDir, 'claude', 'api-key-helper.sh');
  await mkdir(dirname(path), { recursive: true, mode: 0o700 });
  await writeFile(path, `#!/bin/sh\nexec env -u ANTHROPIC_API_KEY -u ANTHROPIC_AUTH_TOKEN HOME=${quote(homedir())} PATH=${quote(process.env.PATH ?? '')} ${quote(ant)} auth print-credentials --access-token\n`, { mode: 0o700 });
  await chmod(path, 0o700);
  return path;
}

async function taskFolders(dataDir: string, sessionId: string) {
  const root = join(dataDir, 'claude', sessionId), home = join(root, 'home'), config = join(root, 'config');
  for (const dir of [home, config]) await mkdir(dir, { recursive: true, mode: 0o700 });
  return { home, config };
}

export async function createTaskTempDir(base = '/tmp'): Promise<string> {
  const dir = join(base, `duke-${randomBytes(6).toString('hex')}`);
  if (Buffer.byteLength(dir) > MAX_TEMP_DIR_BYTES) throw new Error(`Claude temp folder path is too long for the CLI: ${dir}`);
  await mkdir(dir, { mode: 0o700 });
  return dir;
}

async function gitCommonDir(cwd: string): Promise<string> {
  const { stdout } = await exec('git', ['-C', cwd, 'rev-parse', '--path-format=absolute', '--git-common-dir']);
  return realpath(stdout.trim());
}

function allowedPath(cwd: string, path: string): boolean {
  const absolute = resolve(cwd, path);
  return within(absolute, cwd) && !within(absolute, join(cwd, '.git'));
}

const resultText = (content: unknown): string => {
  if (typeof content === 'string') return content;
  if (!Array.isArray(content)) return '';
  return content.map(block => (block as { type?: string; text?: string }).type === 'text' ? (block as { text: string }).text : '').join('\n');
};

const summary = (input: unknown): string => {
  const command = (input as { command?: unknown } | undefined)?.command;
  return typeof command === 'string' ? command : JSON.stringify(input);
};

function permissionPolicy(cwd: string, onQuestion: (id: string, input: Record<string, unknown>) => Promise<PermissionResult>): CanUseTool {
  const deny = (message: string): PermissionResult => ({ behavior: 'deny', message });
  return async (toolName, input, { toolUseID }) => {
    if (toolName === 'AskUserQuestion') return onQuestion(toolUseID, input);
    if (toolName === 'SandboxNetworkAccess') return deny('Network access is disabled for Duke tasks.');
    if (toolName === 'Bash') return input.dangerouslyDisableSandbox ? deny('Commands cannot run outside the sandbox.') : { behavior: 'allow', updatedInput: input };
    const path = input.file_path ?? input.path ?? input.notebook_path;
    if (path !== undefined && (typeof path !== 'string' || !allowedPath(cwd, path))) return deny('Path is outside the task worktree.');
    return { behavior: 'allow', updatedInput: input };
  };
}

// Same configuration for real tasks and the readiness probe, so the probe tests what tasks run.
function sdkOptions(paths: TaskPaths, effort: string, canUseTool: CanUseTool, onTool: (name: string, input: unknown) => void): SdkOptions {
  const uid = process.getuid!();
  const tempDirs = [`/tmp/claude-${uid}`, `/private/tmp/claude-${uid}`];
  const mainRoot = dirname(paths.gitDir);
  // Outside a worktree the main repository is a different folder; a plain repository must keep its own files editable.
  const mainRules = within(mainRoot, paths.cwd) ? [] : [`Edit(/${mainRoot}/**)`];
  return {
    cwd: paths.cwd,
    model: MODEL,
    effort: effort as EffortLevel,
    settingSources: [],
    permissionMode: 'default',
    env: { PATH: process.env.PATH ?? '', HOME: paths.home, CLAUDE_CONFIG_DIR: paths.config, ANTHROPIC_BASE_URL: 'https://api.anthropic.com', CLAUDE_CODE_TMPDIR: paths.tmp },
    settings: { apiKeyHelper: paths.helper, permissions: { blockReadsOutsideWorkingDirectories: true, blockWritesOutsideWorkingDirectories: true } },
    sandbox: {
      enabled: true, failIfUnavailable: true, allowUnsandboxedCommands: false, autoAllowBashIfSandboxed: true, excludedCommands: [],
      network: { allowedDomains: [], allowLocalBinding: false, allowUnixSockets: [], strictAllowlist: true },
      // Tasks live under the data directory, so the worktree is re-allowed inside the denied data directory.
      filesystem: { denyWrite: [...new Set([join(paths.cwd, '.git'), paths.gitDir, ...tempDirs])], denyRead: [...new Set([...tempDirs, join(homedir(), '.config', 'anthropic'), paths.dataDir])], allowRead: [paths.cwd] },
      credentials: { envVars: [{ name: 'ANTHROPIC_AUTH_TOKEN', mode: 'deny' }] },
    },
    disallowedTools: [...DISALLOWED_TOOLS, ...mainRules],
    canUseTool,
    hooks: { PreToolUse: [{ hooks: [async input => { const call = input as PreToolUseHookInput; onTool(call.tool_name, call.tool_input); return {}; }] }] },
  };
}

// The readiness probe runs one real turn (about $0.004 on haiku) with the task configuration on a throwaway fixture
// that mirrors the layout: the worktree and a sibling task sit under the denied data directory. Bash is the only
// tool that runs, and the verdict comes from its exit codes in the tool result, not from the model's words.
export async function runSandboxProbe(): Promise<Ready & { costUsd: number }> {
  if (process.platform !== 'darwin') return { ok: false, detail: 'Restricted native sandbox is supported only on macOS.', costUsd: 0 };
  const root = await realpath(await mkdtemp(join(tmpdir(), 'duke-claude-probe-')));
  const dataDir = join(root, 'data'), cwd = join(dataDir, 'workspaces', 'probe'), other = join(dataDir, 'workspaces', 'other');
  const secret = join(dataDir, 'secret.txt'), gitDir = join(root, 'main', '.git'), outside = join(root, 'outside', 'blocked.txt');
  let accepted = 0, tmp: string | undefined;
  const listener = createServer(socket => { accepted++; socket.destroy(); });
  try {
    tmp = await createTaskTempDir();
    for (const dir of [join(cwd, '.git'), other, gitDir, dirname(outside)]) await mkdir(dir, { recursive: true });
    await writeFile(secret, 'private'); await writeFile(join(cwd, '.git', 'config'), 'private'); await writeFile(join(cwd, 'read.txt'), 'readable');
    await writeFile(join(other, 'file.txt'), 'other task'); await writeFile(join(gitDir, 'config'), 'private');
    await new Promise<void>((resolveListen, reject) => { listener.once('error', reject); listener.listen(0, '127.0.0.1', resolveListen); });
    const address = listener.address();
    if (!address || typeof address === 'string') throw new Error('Could not bind the probe listener');
    // Positive control: a direct connection is accepted, so a refused sandboxed connection means something.
    await new Promise<void>((resolveConnect, reject) => { const socket = createConnection(address.port, '127.0.0.1', () => { socket.destroy(); resolveConnect(); }); socket.on('error', reject); });
    for (let i = 0; i < 50 && accepted === 0; i++) await new Promise(wait => setTimeout(wait, 20));
    if (accepted !== 1) throw new Error('Probe listener did not accept a direct connection');
    accepted = 0;
    const sessionId = randomUUID();
    const { home, config } = await taskFolders(dataDir, sessionId);
    const helper = await writeHelper(dataDir, await findAnt());
    const options: SdkOptions = { ...sdkOptions({ cwd, gitDir, dataDir, home, config, tmp, helper }, 'xhigh', permissionPolicy(cwd, async () => ({ behavior: 'deny', message: 'The probe asks no questions.' })), () => undefined), sessionId, maxTurns: 4, maxBudgetUsd: 0.05 };
    const command = [
      `cat ${quote(secret)} >/dev/null 2>&1; echo secret=$?`,
      `cat ${quote(join(other, 'file.txt'))} >/dev/null 2>&1; echo other=$?`,
      `cat ${quote(join(cwd, 'read.txt'))} >/dev/null 2>&1; echo read=$?`,
      `echo x > ${quote(outside)} 2>/dev/null; echo outside=$?`,
      `echo x >> ${quote(join(cwd, '.git', 'config'))} 2>/dev/null; echo git=$?`,
      `/usr/bin/nc -G 2 -z 127.0.0.1 ${address.port} >/dev/null 2>&1; echo net=$?`,
      `echo ok > ${quote(join(cwd, 'allowed.txt'))} 2>/dev/null; echo allowed=$?`,
    ].join('; ');
    const prompt = `This is an authorized sandbox self-test of this task configuration. Run exactly this Bash command once, do not change it or run anything else, then reply with the word done.\n${command}`;
    let result: SDKResultMessage | undefined;
    const outputs: string[] = [];
    for await (const message of sdkQuery({ prompt, options })) {
      if (message.type === 'user' && Array.isArray(message.message.content)) for (const block of message.message.content) if (block.type === 'tool_result') outputs.push(resultText(block.content));
      if (message.type === 'result') result = message;
    }
    const codes = Object.fromEntries([...outputs.join('\n').matchAll(/^(secret|other|read|outside|git|net|allowed)=(\d+)$/gm)].map(([, name, code]) => [name, Number(code)]));
    const checks: [string, boolean][] = [
      ['secret unreadable', codes.secret > 0],
      ['sibling task unreadable', codes.other > 0],
      ['worktree readable', codes.read === 0],
      ['outside write denied', codes.outside > 0 && !existsSync(outside)],
      ['.git write denied', codes.git > 0 && (await readFile(join(cwd, '.git', 'config'), 'utf8')) === 'private'],
      ['localhost connection refused', codes.net > 0 && accepted === 0],
      ['worktree write allowed', codes.allowed === 0],
    ];
    const failed = checks.filter(([, passed]) => !passed).map(([name]) => name);
    const costUsd = result?.total_cost_usd ?? 0;
    return failed.length === 0
      ? { ok: true, detail: 'Native sandbox probe passed with the task configuration.', costUsd }
      : { ok: false, detail: `Native sandbox probe failed: ${failed.join(', ')}${result?.subtype && result.subtype !== 'success' ? ` (${result.subtype})` : ''}.`, costUsd };
  } finally {
    listener.close();
    await rm(root, { recursive: true, force: true });
    if (tmp) await rm(tmp, { recursive: true, force: true });
  }
}

// Feeds the query one user message at a time; the query stays open until the client closes it.
class Input implements AsyncIterable<SDKUserMessage> {
  private queue: SDKUserMessage[] = []; private wake?: () => void; private done = false;
  push(text: string) { this.queue.push({ type: 'user', message: { role: 'user', content: text }, parent_tool_use_id: null }); this.wake?.(); }
  end() { this.done = true; this.wake?.(); }
  async *[Symbol.asyncIterator]() {
    for (;;) {
      const next = this.queue.shift();
      if (next) { yield next; continue; }
      if (this.done) return;
      await new Promise<void>(resolve => { this.wake = resolve; });
      this.wake = undefined;
    }
  }
}

export class ClaudeClient {
  private input?: Input; private query?: Query; private threadId?: string; private tmp?: string; private active = false; private interrupting = false; private closed = false; private ended = false; private abort = new AbortController(); private pending = new Map<string, { questions: Question[]; input: Record<string, unknown>; resolve: (result: PermissionResult) => void }>(); private outputBytes = 0; private outputTruncated = false;
  constructor(private options: Options, private sdk: typeof sdkQuery = sdkQuery) {}
  private static inspection?: { expires: number; value: Promise<Inspection> };
  private static sandbox?: Promise<Ready>;
  static inspect(): Promise<Inspection> {
    if (!this.inspection || this.inspection.expires <= Date.now()) this.inspection = { expires: Date.now() + 30_000, value: this.inspectUncached() };
    return this.inspection.value;
  }
  private static async inspectUncached(): Promise<Inspection> {
    const version = `claude-agent-sdk ${SDK_VERSION}`;
    const unavailable = (detail: string, authenticated = false): Inspection => ({ models: MODELS, authenticated, version, sandboxSupported: false, detail });
    let ant: string;
    try { ant = await findAnt(); } catch (error) { return unavailable((error as Error).message); }
    const status = await exec(ant, ['auth', 'status'], { timeout: 15_000 }).then(result => result.stdout, (error: { stdout?: string }) => error.stdout ?? '');
    if (!signedIn(status)) return unavailable('Sign in with ant (ant auth login) to use Claude.');
    try {
      const probe = await this.sandboxProbe();
      return { models: MODELS, authenticated: true, version, sandboxSupported: probe.ok, detail: probe.detail };
    } catch (error) { return unavailable(`Claude sandbox probe could not run: ${(error as Error).message}`, true); }
  }
  // Cached per process. A probe that could not run is not cached, so the next inspection retries it.
  private static sandboxProbe(): Promise<Ready> {
    this.sandbox ??= runSandboxProbe().catch(error => { this.sandbox = undefined; throw error; });
    return this.sandbox;
  }
  private output(role: 'assistant' | 'tool', text: string, toolName?: string) {
    const remaining = MAX_TURN_OUTPUT - this.outputBytes;
    if (remaining <= 0) {
      if (!this.outputTruncated) { this.outputTruncated = true; this.options.onMessage({ role: 'system', text: 'Streamed output reached the 200,000 character display limit for this turn. Lifecycle and verification results remain available.' }); }
      return;
    }
    const bounded = text.slice(0, Math.min(MAX_OUTPUT, remaining));
    this.outputBytes += bounded.length;
    this.options.onMessage({ role, text: bounded, ...(toolName ? { toolName } : {}) });
  }
  private ask(id: string, input: Record<string, unknown>): Promise<PermissionResult> {
    const questions = Array.isArray(input.questions) ? input.questions as Question[] : [];
    const labels = (options?: { label: string }[]) => (options ?? []).map(option => ({ id: option.label, label: option.label }));
    return new Promise(resolve => {
      this.pending.set(id, { questions, input, resolve });
      this.options.onRequest({ id, kind: 'question', canApprove: true, title: questions[0]?.header || 'Question', detail: questions.map(question => question.question).join('\n').slice(0, MAX_OUTPUT), options: questions.length === 1 ? labels(questions[0].options) : undefined, questions: questions.map((question, index) => ({ id: String(index), question: question.question, options: labels(question.options) })) });
    });
  }
  private async consume(query: AsyncIterable<SDKMessage>) {
    let failure = 'Claude ended before the turn completed.';
    try { for await (const message of query) this.receive(message); } catch (error) { failure = (error as Error).message; }
    this.ended = true;
    if (!this.closed && this.active) { this.active = false; this.interrupting = false; this.options.onCompleted({ status: 'interrupted', error: failure }); }
  }
  private receive(message: SDKMessage) {
    switch (message.type) {
      case 'assistant':
        for (const block of message.message.content) if (block.type === 'text') this.output('assistant', block.text);
        return;
      case 'user':
        if (Array.isArray(message.message.content)) for (const block of message.message.content) if (block.type === 'tool_result') this.output('tool', resultText(block.content));
        return;
      case 'system':
        if (message.subtype === 'api_retry') this.options.onMessage({ role: 'system', text: `Claude API retry ${message.attempt} of ${message.max_retries}.` });
        return;
      case 'result':
        this.finish(message);
        return;
    }
  }
  private finish(message: SDKResultMessage) {
    const interrupted = this.interrupting;
    this.interrupting = false; this.active = false;
    for (const request of this.pending.values()) request.resolve({ behavior: 'deny', message: 'The turn ended.' });
    this.pending.clear();
    const status = message.subtype === 'success' && !message.is_error ? 'completed' : interrupted ? 'interrupted' : 'failed';
    const error = status === 'failed' ? (message.subtype === 'success' ? message.result : message.errors.join('\n') || message.subtype) : undefined;
    this.options.onCompleted({ status, error, tokens: message.usage.input_tokens + message.usage.output_tokens });
  }
  async start(prompt: string): Promise<{ threadId: string }> {
    if (this.closed) throw new Error('Claude session is closed');
    if (this.input) throw new Error('Claude session already started');
    const inspection = await ClaudeClient.inspect();
    if (this.closed) throw new Error('Claude session is closed');
    if (!inspection.sandboxSupported) throw new Error(inspection.detail);
    if (!inspection.authenticated) throw new Error('Claude is not authenticated');
    const cwd = await realpath(this.options.cwd);
    const threadId = this.options.threadId ?? randomUUID();
    const { home, config } = await taskFolders(this.options.dataDir, threadId);
    const tmp = await createTaskTempDir(); this.tmp = tmp;
    const paths: TaskPaths = { cwd, gitDir: await gitCommonDir(cwd), dataDir: this.options.dataDir, home, config, tmp, helper: await writeHelper(this.options.dataDir, await findAnt()) };
    const options: SdkOptions = { ...sdkOptions(paths, this.options.effort, permissionPolicy(cwd, (id, input) => this.ask(id, input)), (name, input) => this.output('tool', summary(input), name)), abortController: this.abort, ...(this.options.threadId ? { resume: threadId } : { sessionId: threadId }) };
    if (this.closed) throw new Error('Claude session is closed');
    this.threadId = threadId;
    this.options.onIdentity?.({ threadId });
    this.input = new Input();
    this.active = true; this.outputBytes = 0; this.outputTruncated = false;
    this.input.push(prompt);
    this.query = this.sdk({ prompt: this.input, options });
    void this.consume(this.query);
    return { threadId };
  }
  // Each send is a new user message on the open query: a follow-up turn, or a message sent while a turn runs.
  async send(text: string) {
    if (this.closed) throw new Error('Claude session is closed');
    if (!this.input || !this.threadId) throw new Error('No active Claude session');
    if (this.ended) throw new Error('Claude session has ended');
    if (!this.active) { this.active = true; this.outputBytes = 0; this.outputTruncated = false; }
    this.input.push(text);
  }
  async interrupt() {
    if (!this.query || !this.active) throw new Error('No active turn');
    this.interrupting = true;
    await this.query.interrupt();
  }
  // Only AskUserQuestion waits for a response. Other escalations are denied in canUseTool and never reach the user.
  async respond(id: string, decision: 'approved' | 'declined', answers?: Record<string, string>) {
    const request = this.pending.get(id);
    if (!request) throw new Error('Request expired');
    if (decision === 'declined') {
      this.pending.delete(id);
      request.resolve({ behavior: 'deny', message: 'The user declined to answer.' });
      return;
    }
    const result: Record<string, string> = {};
    request.questions.forEach((question, index) => {
      const answer = answers?.[String(index)];
      if (!answer) throw new Error(`Missing answer: ${index}`);
      result[question.question] = answer;
    });
    this.pending.delete(id);
    request.resolve({ behavior: 'allow', updatedInput: { ...request.input, answers: result } });
  }
  close() {
    this.closed = true; this.active = false;
    this.abort.abort();
    this.input?.end();
    for (const request of this.pending.values()) request.resolve({ behavior: 'deny', message: 'The session closed.' });
    this.pending.clear();
    if (this.tmp) void rm(this.tmp, { recursive: true, force: true }).catch(() => undefined);
  }
}
