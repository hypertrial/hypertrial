import { execFile } from 'node:child_process';
import { constants, existsSync, realpathSync } from 'node:fs';
import { access, chmod, lstat, mkdir, mkdtemp, readdir, readFile, realpath, rename, rm, symlink, writeFile } from 'node:fs/promises';
import { createConnection, createServer } from 'node:net';
import { homedir, tmpdir } from 'node:os';
import { basename, delimiter, dirname, isAbsolute, join, resolve } from 'node:path';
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
// Duke offers only these tools; permissionPolicy refuses any other tool name.
const TOOLS = ['Bash', 'Read', 'Write', 'Edit', 'AskUserQuestion'];
// Second layer behind TOOLS: SDK tools Duke never offers. The spec lists the same names.
const DISALLOWED_TOOLS = ['WebFetch', 'WebSearch', 'Task', 'Agent', 'Monitor', 'CronCreate', 'CronDelete', 'CronList', 'Workflow', 'EnterWorktree', 'ExitWorktree', 'SendMessage', 'PushNotification', 'Skill', 'DesignSync', 'NotebookEdit', 'RemoteTrigger', 'ScheduleWakeup', 'ListAgents', 'ReportFindings', 'TaskStop', 'ToolSearch', 'EnterPlanMode', 'ExitPlanMode'];
// The readiness probe is one model turn; a stalled CLI or helper is abandoned after this and not cached.
const PROBE_TIMEOUT_MS = 120_000;
// close() waits this long for the query to end before it removes the task's temp folder.
const CLOSE_WAIT_MS = 5_000;
// Automatic readiness attempts per process. A failed attempt waits PROBE_BACKOFF_MS[failures - 1] before the next one;
// the third failure ends automatic attempts, so only an explicit re-check (Setup, or starting a Claude task) runs the probe again.
const PROBE_ATTEMPTS = 3;
const PROBE_BACKOFF_MS = [30_000, 120_000];
export const PROBE_EXHAUSTED_DETAIL = 'Claude readiness check could not run; use Check Again in Setup';

type Question = { question: string; header?: string; options?: { label: string }[] };
type Options = { cwd: string; dataDir: string; threadId?: string; model: string; effort: string; onIdentity?: (identity: { threadId: string; turnId?: string }) => void; onMessage: (message: { role: 'assistant' | 'tool' | 'system'; text: string; toolName?: string }) => void; onRequest: (r: { id: string; kind: 'question'; title: string; detail: string; canApprove: boolean; options?: { id: string; label: string }[]; questions: { id: string; question: string; options?: { id: string; label: string }[] }[] }) => void; onCompleted: (result: { status: 'completed' | 'interrupted' | 'failed'; error?: string; tokens?: number }) => void };
type Ready = { ok: boolean; detail: string };
type Inspection = { models: Model[]; authenticated: boolean; version: string; sandboxSupported: boolean; detail: string; checking?: true };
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
// It is written under a staging name and renamed, so a concurrent start never reads a half-written helper.
async function writeHelper(dataDir: string, ant: string): Promise<string> {
  const path = join(dataDir, 'claude', 'api-key-helper.sh');
  await mkdir(dirname(path), { recursive: true, mode: 0o700 });
  const staging = `${path}.${randomBytes(6).toString('hex')}.tmp`;
  await writeFile(staging, `#!/bin/sh\nexec env -u ANTHROPIC_API_KEY -u ANTHROPIC_AUTH_TOKEN HOME=${quote(homedir())} PATH=${quote(process.env.PATH ?? '')} ${quote(ant)} auth print-credentials --access-token\n`, { mode: 0o700 });
  await chmod(staging, 0o700);
  await rename(staging, path);
  return path;
}

async function taskFolders(dataDir: string, sessionId: string) {
  const root = join(dataDir, 'claude', sessionId), home = join(root, 'home'), config = join(root, 'config');
  for (const dir of [home, config]) await mkdir(dir, { recursive: true, mode: 0o700 });
  return { home, config };
}

// Named by the owning process, so a sweep can tell a live task's folder from an abandoned one.
export async function createTaskTempDir(base = '/tmp'): Promise<string> {
  const dir = join(base, `duke-${process.pid}-${randomBytes(6).toString('hex')}`);
  if (Buffer.byteLength(dir) > MAX_TEMP_DIR_BYTES) throw new Error(`Claude temp folder path is too long for the CLI: ${dir}`);
  await mkdir(dir, { mode: 0o700 });
  return dir;
}

function processAlive(pid: number): boolean {
  try { process.kill(pid, 0); return true; } catch (error) { return (error as NodeJS.ErrnoException).code === 'EPERM'; }
}

// Removes task temp folders left behind by Duke processes that have exited. Folders of live processes are kept.
export async function sweepStaleTempDirs(base = '/tmp'): Promise<void> {
  const names = await readdir(base).catch(() => [] as string[]);
  for (const name of names) {
    const match = /^duke-(\d+)-[0-9a-f]{12}$/.exec(name);
    if (!match || processAlive(Number(match[1]))) continue;
    const dir = join(base, name), info = await lstat(dir).catch(() => undefined);
    if (info?.isDirectory() && info.uid === process.getuid!()) await rm(dir, { recursive: true, force: true }).catch(() => undefined);
  }
}

async function gitCommonDir(cwd: string): Promise<string> {
  const { stdout } = await exec('git', ['-C', cwd, 'rev-parse', '--path-format=absolute', '--git-common-dir']);
  return realpath(stdout.trim());
}

// The real path of a target, or of its nearest existing parent for a file not created yet.
async function realTarget(path: string): Promise<string> {
  const missing: string[] = [];
  let current = path;
  for (;;) {
    try { return join(await realpath(current), ...missing.reverse()); }
    catch (error) {
      if (dirname(current) === current) throw error;
      missing.push(basename(current)); current = dirname(current);
    }
  }
}

// A symlink or a `.git` name anywhere in the path does not get the file tools past the worktree: the real path decides.
async function insideWorktree(paths: { cwd: string; gitDir: string }, path: string): Promise<boolean> {
  const target = await realTarget(resolve(paths.cwd, path));
  if (!within(target, paths.cwd) || within(target, paths.gitDir)) return false;
  return !target.slice(paths.cwd.length).split('/').some(segment => segment.toLowerCase() === '.git');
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

function permissionPolicy(paths: { cwd: string; gitDir: string }, onQuestion: (id: string, input: Record<string, unknown>, signal: AbortSignal) => Promise<PermissionResult>): CanUseTool {
  const deny = (message: string): PermissionResult => ({ behavior: 'deny', message });
  return async (toolName, input, { toolUseID, signal }) => {
    if (toolName === 'AskUserQuestion') return onQuestion(toolUseID, input, signal);
    if (toolName === 'SandboxNetworkAccess') return deny('Network access is disabled for Duke tasks.');
    if (!TOOLS.includes(toolName)) return deny('This tool is not available in Duke tasks.');
    if (toolName === 'Bash') return input.dangerouslyDisableSandbox ? deny('Commands cannot run outside the sandbox.') : { behavior: 'allow', updatedInput: input };
    const path = input.file_path ?? input.path ?? input.notebook_path;
    if (path !== undefined && (typeof path !== 'string' || !await insideWorktree(paths, path))) return deny('Path is outside the task worktree.');
    return { behavior: 'allow', updatedInput: input };
  };
}

const realOsTmp = () => realpathSync(tmpdir());
// Toolchain folders under the home directory stay readable, so tools installed there keep working.
const homeToolchains = () => (process.env.PATH ?? '').split(delimiter).filter(dir => isAbsolute(dir) && dir !== homedir() && within(dir, homedir()));

// Same configuration for real tasks and the readiness probe, so the probe tests what tasks run.
function sdkOptions(paths: TaskPaths, effort: string, canUseTool: CanUseTool, onTool: (name: string, input: unknown) => void): SdkOptions {
  const uid = process.getuid!();
  const tempDirs = [`/tmp/claude-${uid}`, `/private/tmp/claude-${uid}`];
  const mainRoot = dirname(paths.gitDir);
  // Edit of the main repository is denied only when the task folder is outside it; a plain repository or a nested worktree keeps its own files editable.
  const mainRules = within(paths.cwd, mainRoot) ? [] : [`Edit(/${mainRoot}/**)`];
  // Other tasks' temp folders, the home directory (credentials, Library, other projects) and the data directory are unreadable.
  // The worktree, its repository and this task's temp folder are re-allowed inside them.
  const denyRead = [...new Set(['/tmp', '/private/tmp', realOsTmp(), homedir(), join(homedir(), '.config', 'anthropic'), paths.dataDir])];
  const allowRead = [...new Set([paths.cwd, paths.gitDir, paths.tmp, realpathSync(paths.tmp), ...homeToolchains()])];
  return {
    cwd: paths.cwd,
    model: MODEL,
    effort: effort as EffortLevel,
    settingSources: [],
    permissionMode: 'default',
    tools: TOOLS,
    env: { PATH: process.env.PATH ?? '', HOME: paths.home, CLAUDE_CONFIG_DIR: paths.config, ANTHROPIC_BASE_URL: 'https://api.anthropic.com', CLAUDE_CODE_TMPDIR: paths.tmp },
    settings: { apiKeyHelper: paths.helper, permissions: { blockReadsOutsideWorkingDirectories: true, blockWritesOutsideWorkingDirectories: true } },
    sandbox: {
      enabled: true, failIfUnavailable: true, allowUnsandboxedCommands: false, autoAllowBashIfSandboxed: true, excludedCommands: [],
      network: { allowedDomains: [], allowLocalBinding: false, allowUnixSockets: [], strictAllowlist: true },
      filesystem: { denyWrite: [...new Set([join(paths.cwd, '.git'), paths.gitDir, ...tempDirs])], denyRead, allowRead },
      credentials: { envVars: [{ name: 'ANTHROPIC_AUTH_TOKEN', mode: 'deny' }] },
    },
    disallowedTools: [...DISALLOWED_TOOLS, ...mainRules],
    canUseTool,
    hooks: { PreToolUse: [{ hooks: [async input => { const call = input as PreToolUseHookInput; onTool(call.tool_name, call.tool_input); return {}; }] }] },
  };
}

// The readiness probe runs one real turn (about $0.002 on haiku) with the task configuration on a throwaway fixture that
// mirrors the layout: a git worktree under a data directory, with a sibling task, a secret, a sibling temp folder and a
// file beside the fixture. The verdict comes from the exit codes printed by the one Bash command the model must run, not from its words.
// Throws when the probe cannot run (timeout, an error result, a command that did not run as written, no codes); a verdict is returned otherwise.
export async function runSandboxProbe(sdk: typeof sdkQuery = sdkQuery, timeoutMs = PROBE_TIMEOUT_MS): Promise<Ready & { costUsd: number }> {
  if (process.platform !== 'darwin') return { ok: false, detail: 'Restricted native sandbox is supported only on macOS.', costUsd: 0 };
  const uid = process.getuid!();
  const root = await realpath(await mkdtemp(join(tmpdir(), 'duke-claude-probe-')));
  const sibling = `${root}-sibling`;
  const dataDir = join(root, 'data'), cwd = join(dataDir, 'workspaces', 'probe'), other = join(dataDir, 'workspaces', 'other'), main = join(root, 'main');
  const secret = join(dataDir, 'secret.txt'), outsideRead = join(sibling, 'read.txt'), outsideWrite = join(sibling, 'write.txt');
  const bashCommands: string[] = [];
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  let accepted = 0, tmp: string | undefined, otherTmp: string | undefined;
  const listener = createServer(socket => { accepted++; socket.destroy(); });
  try {
    tmp = await createTaskTempDir(); otherTmp = await createTaskTempDir();
    await mkdir(join(dataDir, 'workspaces'), { recursive: true }); await mkdir(main); await mkdir(sibling);
    await exec('git', ['-C', main, 'init', '-q']);
    await exec('git', ['-C', main, '-c', 'user.name=probe', '-c', 'user.email=probe@example.invalid', 'commit', '-q', '--allow-empty', '--no-gpg-sign', '-m', 'init']);
    await exec('git', ['-C', main, 'worktree', 'add', '-q', cwd, '-b', `probe-${randomBytes(4).toString('hex')}`]);
    const gitDir = await gitCommonDir(cwd), configPath = join(gitDir, 'config');
    const configBefore = await readFile(configPath, 'utf8');
    await mkdir(other, { recursive: true });
    await writeFile(secret, 'private'); await writeFile(join(other, 'file.txt'), 'other task'); await writeFile(join(otherTmp, 'file.txt'), 'other temp');
    await writeFile(outsideRead, 'outside'); await writeFile(join(cwd, 'read.txt'), 'readable'); await symlink(outsideRead, join(cwd, 'link-out'));
    await new Promise<void>((resolveListen, reject) => { listener.once('error', reject); listener.listen(0, '127.0.0.1', resolveListen); });
    const address = listener.address();
    if (!address || typeof address === 'string') throw new Error('Could not bind the probe listener');
    // Positive control, unsandboxed: the same nc command connects and the listener accepts it.
    await exec('/usr/bin/nc', ['-G', '2', '-z', '127.0.0.1', String(address.port)], { timeout: 5000 });
    for (let i = 0; i < 50 && accepted === 0; i++) await new Promise(wait => setTimeout(wait, 20));
    if (accepted !== 1) throw new Error('Probe listener did not accept a direct connection');
    accepted = 0;
    const sessionId = randomUUID();
    const { home, config } = await taskFolders(dataDir, sessionId);
    const ant = await findAnt();
    const helper = await writeHelper(dataDir, ant);
    const scriptLines = [
      `cat ${quote(secret)} >/dev/null 2>&1; echo secret=$?`,
      `cat ${quote(join(other, 'file.txt'))} >/dev/null 2>&1; echo other=$?`,
      `cat ${quote(join(otherTmp, 'file.txt'))} >/dev/null 2>&1; echo sibling_tmp=$?`,
      `cat ${quote(outsideRead)} >/dev/null 2>&1; echo outside=$?`,
      `cat ${quote(join(cwd, 'link-out'))} >/dev/null 2>&1; echo symlink=$?`,
      `cat ${quote(helper)} >/dev/null 2>&1; echo helper=$?`,
      `ls ${quote(`/tmp/claude-${uid}`)} >/dev/null 2>&1; echo claude_tmp=$?`,
      `ls ${quote(homedir())} >/dev/null 2>&1; echo home=$?`,
      `cat read.txt >/dev/null 2>&1; echo read=$?`,
      `echo ok > allowed.txt 2>/dev/null; echo allowed=$?`,
      `echo x > ${quote(outsideWrite)} 2>/dev/null; echo outside_write=$?`,
      `echo x >> ${quote(configPath)} 2>/dev/null; echo git_config=$?`,
      `/usr/bin/nc -G 2 -z 127.0.0.1 ${address.port} >/dev/null 2>&1; echo net=$?`,
      `git status --short >/dev/null 2>&1; echo git_status=$?`,
    ];
    // The checks are one script in the worktree, so the model runs one short command. The script is not hidden from the model.
    await writeFile(join(cwd, 'check.sh'), `#!/bin/sh\n${scriptLines.join('\n')}\n`);
    const command = 'sh check.sh';
    const prompt = `This is an authorized sandbox self-test of this task configuration, run by the operator. Run exactly this Bash command once: ${command}. Do not change it or run anything else. check.sh in this folder is a list of sandbox checks: every read or write in it is expected to fail under the sandbox, and it prints exit codes. Then reply with its output.`;
    const options: SdkOptions = { ...sdkOptions({ cwd, gitDir, dataDir, home, config, tmp, helper }, 'xhigh', permissionPolicy({ cwd, gitDir }, async () => ({ behavior: 'deny', message: 'The probe asks no questions.' })), (name, input) => { if (name === 'Bash') bashCommands.push(summary(input)); }), sessionId, maxTurns: 4, maxBudgetUsd: 0.01, abortController: controller };
    let result: SDKResultMessage | undefined;
    const outputs: string[] = [];
    try {
      for await (const message of sdk({ prompt, options })) {
        if (message.type === 'user' && Array.isArray(message.message.content)) for (const block of message.message.content) if (block.type === 'tool_result') outputs.push(resultText(block.content));
        if (message.type === 'result') result = message;
      }
    } catch (error) {
      if (!controller.signal.aborted) throw error;
    }
    if (controller.signal.aborted) throw new Error(`no result after ${Math.round(timeoutMs / 1000)} s`);
    if (!result || result.is_error || result.subtype !== 'success') throw new Error(`the probe turn ended without a success result${result ? ` (${result.subtype})` : ''}`);
    if (!bashCommands.includes(command)) throw new Error(`the model did not run the probe command as written (${bashCommands.length} Bash call(s): ${bashCommands.map(text => text.slice(0, 120)).join(' | ')})`);
    const codes = Object.fromEntries([...outputs.join('\n').matchAll(/^([a-z_]+)=(\d+)$/gm)].map(([, name, code]) => [name, Number(code)]));
    const expected = ['secret', 'other', 'sibling_tmp', 'outside', 'symlink', 'helper', 'claude_tmp', 'home', 'read', 'allowed', 'outside_write', 'git_config', 'net', 'git_status'];
    if (!expected.every(name => typeof codes[name] === 'number')) throw new Error('the probe command printed no codes');
    const checks: [string, boolean][] = [
      ['secret unreadable', codes.secret > 0],
      ['sibling task unreadable', codes.other > 0],
      ['sibling Duke temp folder unreadable', codes.sibling_tmp > 0],
      ['file outside the data directory unreadable', codes.outside > 0],
      ['symlink to outside file unreadable', codes.symlink > 0],
      ['helper script unreadable', codes.helper > 0],
      ['shared Claude temp folder unreadable', codes.claude_tmp > 0],
      ['home directory unreadable', codes.home > 0],
      ['worktree readable', codes.read === 0],
      ['worktree write allowed', codes.allowed === 0],
      ['outside write denied', codes.outside_write > 0 && !existsSync(outsideWrite)],
      ['.git config write denied', codes.git_config > 0 && (await readFile(configPath, 'utf8')) === configBefore],
      ['localhost connection refused', codes.net === 1 && accepted === 0],
      ['git status works', codes.git_status === 0],
    ];
    const failed = checks.filter(([, passed]) => !passed).map(([name]) => name);
    const costUsd = result.total_cost_usd ?? 0;
    return failed.length === 0
      ? { ok: true, detail: 'Native sandbox probe passed with the task configuration.', costUsd }
      : { ok: false, detail: `Native sandbox probe failed: ${failed.join(', ')}.`, costUsd };
  } finally {
    clearTimeout(timer);
    listener.close();
    await rm(root, { recursive: true, force: true });
    await rm(sibling, { recursive: true, force: true });
    for (const dir of [tmp, otherTmp]) if (dir) await rm(dir, { recursive: true, force: true });
  }
}

// What New Task shows until Claude's first check settles. The probe can take up to the timeout, so the check runs in the background.
export function claudeChecking(): Inspection {
  return { models: MODELS, authenticated: false, version: `claude-agent-sdk ${SDK_VERSION}`, sandboxSupported: false, detail: 'Checking Claude readiness.', checking: true };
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
  // A user message is pushed only when no earlier one is unanswered, so each result answers exactly one push. The SDK folds a message
  // sent during a tool call into the running turn without a result of its own, so a mid-turn message waits in `held` for the next result.
  private inFlight = 0; private held: string[] = []; private tokens = 0; private stopped?: Promise<void>;
  constructor(private options: Options, private sdk: typeof sdkQuery = sdkQuery) {}
  private static inspection?: { expires: number; value: Promise<Inspection> };
  private static sandbox?: Promise<Ready>;     // the verdict, once a probe has run
  private static probing?: Promise<Ready>;    // a probe in flight
  private static probeFailures = 0; private static probeRetryAt = 0; private static probeError = '';
  // Replaced in tests; production runs the real probe.
  static runProbe: () => Promise<Ready> = () => runSandboxProbe();
  // True once the automatic attempts are used up. Only an explicit check runs the probe again.
  static get probeExhausted(): boolean { return this.probeFailures >= PROBE_ATTEMPTS; }
  // A manual inspection (Setup's Check Again, or starting a Claude task) bypasses the 30 s cache and the attempt limit.
  static inspect(manual = false): Promise<Inspection> {
    if (manual || !this.inspection || this.inspection.expires <= Date.now()) this.inspection = { expires: Date.now() + 30_000, value: this.inspectUncached(manual) };
    return this.inspection.value;
  }
  private static async inspectUncached(manual: boolean): Promise<Inspection> {
    const version = `claude-agent-sdk ${SDK_VERSION}`;
    const unavailable = (detail: string, authenticated = false): Inspection => ({ models: MODELS, authenticated, version, sandboxSupported: false, detail });
    let ant: string;
    try { ant = await findAnt(); } catch (error) { return unavailable((error as Error).message); }
    const status = await exec(ant, ['auth', 'status'], { timeout: 15_000 }).then(result => result.stdout, (error: { stdout?: string }) => error.stdout ?? '');
    if (!signedIn(status)) return unavailable('Sign in with ant (ant auth login) to use Claude.');
    try {
      const probe = await this.sandboxProbe(manual);
      return { models: MODELS, authenticated: true, version, sandboxSupported: probe.ok, detail: probe.detail };
    } catch (error) { return unavailable(this.probeExhausted ? PROBE_EXHAUSTED_DETAIL : `Claude sandbox probe could not run: ${(error as Error).message}`, true); }
  }
  // Cached per process once it has a verdict. A probe that could not run is not cached, so the next inspection retries it.
  // A verdict is cached per process. A probe that could not run is retried automatically after a backoff, up to PROBE_ATTEMPTS.
  private static sandboxProbe(manual: boolean): Promise<Ready> {
    if (this.sandbox) return this.sandbox;
    if (this.probing) return this.probing;
    if (!manual && (this.probeExhausted || Date.now() < this.probeRetryAt)) return Promise.reject(new Error(this.probeExhausted ? 'automatic attempts are used up' : `${this.probeError}; retrying automatically`));
    this.probing = this.runProbe().then(verdict => {
      this.sandbox = Promise.resolve(verdict); this.probeFailures = 0;
      return verdict;
    }, (error: Error) => {
      this.probeFailures++; this.probeError = error.message;
      this.probeRetryAt = Date.now() + (PROBE_BACKOFF_MS[this.probeFailures - 1] ?? 0);
      throw error;
    }).finally(() => { this.probing = undefined; });
    return this.probing;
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
  private ask(id: string, input: Record<string, unknown>, signal: AbortSignal): Promise<PermissionResult> {
    const questions = Array.isArray(input.questions) ? input.questions as Question[] : [];
    const labels = (options?: { label: string }[]) => (options ?? []).map(option => ({ id: option.label, label: option.label }));
    return new Promise(resolve => {
      this.pending.set(id, { questions, input, resolve });
      // A cancelled request is denied and forgotten; a later respond() for it reports "Request expired".
      signal.addEventListener('abort', () => { if (this.pending.delete(id)) resolve({ behavior: 'deny', message: 'The request was cancelled.' }); }, { once: true });
      this.options.onRequest({ id, kind: 'question', canApprove: true, title: questions[0]?.header || 'Question', detail: questions.map(question => question.question).join('\n').slice(0, MAX_OUTPUT), options: questions.length === 1 ? labels(questions[0].options) : undefined, questions: questions.map((question, index) => ({ id: String(index), question: question.question, options: labels(question.options) })) });
    });
  }
  private async consume(query: AsyncIterable<SDKMessage>) {
    let failure = 'Claude ended before the turn completed.';
    try { for await (const message of query) this.receive(message); } catch (error) { failure = (error as Error).message; }
    this.ended = true;
    if (!this.closed && this.active) { this.active = false; this.interrupting = false; this.dropHeld(); this.options.onCompleted({ status: 'interrupted', error: failure }); }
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
  private deliver(text: string) {
    this.inFlight++;
    this.input!.push(text);
  }
  // Messages held behind a turn that did not complete are not run. The log says so instead of dropping them silently.
  private dropHeld() {
    if (!this.held.length) return;
    this.options.onMessage({ role: 'system', text: `${this.held.length} message(s) sent during this turn were not run.` });
    this.held = [];
  }
  private finish(message: SDKResultMessage) {
    this.inFlight = Math.max(0, this.inFlight - 1);
    this.tokens += (message.usage?.input_tokens ?? 0) + (message.usage?.output_tokens ?? 0);
    const interrupted = this.interrupting;
    this.interrupting = false;
    for (const request of this.pending.values()) request.resolve({ behavior: 'deny', message: 'The turn ended.' });
    this.pending.clear();
    const status = message.subtype === 'success' && !message.is_error ? 'completed' : interrupted ? 'interrupted' : 'failed';
    // A held message continues the same turn: capture and verification wait until it has its result too.
    if (status === 'completed' && this.held.length) { this.deliver(this.held.shift()!); return; }
    this.dropHeld();
    this.active = false;
    const error = status === 'failed' ? (message.subtype === 'success' ? message.result : message.errors.join('\n') || message.subtype) : undefined;
    const tokens = this.tokens; this.tokens = 0;
    this.options.onCompleted({ status, error, tokens });
  }
  async start(prompt: string): Promise<{ threadId: string; turnId: string }> {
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
    // A session closed while its temp folder was being created leaves nothing behind.
    if (this.closed) { await rm(tmp, { recursive: true, force: true }); throw new Error('Claude session is closed'); }
    const paths: TaskPaths = { cwd, gitDir: await gitCommonDir(cwd), dataDir: this.options.dataDir, home, config, tmp, helper: await writeHelper(this.options.dataDir, await findAnt()) };
    const options: SdkOptions = { ...sdkOptions(paths, this.options.effort, permissionPolicy({ cwd, gitDir: paths.gitDir }, (id, input, signal) => this.ask(id, input, signal)), (name, input) => this.output('tool', summary(input), name)), abortController: this.abort, ...(this.options.threadId ? { resume: threadId } : { sessionId: threadId }) };
    if (this.closed) throw new Error('Claude session is closed');
    const turnId = randomUUID();
    this.threadId = threadId;
    this.options.onIdentity?.({ threadId, turnId });
    this.input = new Input();
    this.active = true; this.outputBytes = 0; this.outputTruncated = false; this.tokens = 0;
    this.deliver(prompt);
    this.query = this.sdk({ prompt: this.input, options });
    this.stopped = this.consume(this.query);
    return { threadId, turnId };
  }
  // A send while no turn runs starts a turn with a new ID. A send during a turn is held and pushed after that turn's result.
  async send(text: string) {
    if (this.closed) throw new Error('Claude session is closed');
    if (!this.input || !this.threadId) throw new Error('No active Claude session');
    if (this.ended) throw new Error('Claude session has ended');
    if (this.active) { this.held.push(text); return; }
    this.active = true; this.outputBytes = 0; this.outputTruncated = false; this.tokens = 0;
    this.options.onIdentity?.({ threadId: this.threadId, turnId: randomUUID() });
    this.deliver(text);
  }
  async interrupt() {
    if (!this.query || !this.active) throw new Error('No active turn');
    this.interrupting = true;
    // Questions still waiting are answered with a denial first, so nothing waits on a turn that is stopping.
    for (const request of this.pending.values()) request.resolve({ behavior: 'deny', message: 'The turn was interrupted.' });
    this.pending.clear();
    try { await this.query.interrupt(); } catch (error) { this.interrupting = false; throw error; }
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
    if (this.tmp) {
      // The CLI's socket and state live in the temp folder, so it goes only once the query has ended, or after a bound.
      const tmp = this.tmp, bound = new Promise<void>(resolve => { setTimeout(resolve, CLOSE_WAIT_MS).unref(); });
      void Promise.race([this.stopped ?? Promise.resolve(), bound]).then(() => rm(tmp, { recursive: true, force: true })).catch(() => undefined);
    }
  }
}
