import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { join } from 'node:path';
import { ClaudeClient, createTaskTempDir, signedIn } from './claude';

const uid = process.getuid!();
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const READY = { models: [], authenticated: true, version: 'claude-agent-sdk 0.3.337', sandboxSupported: true, detail: 'verified' };
const DISALLOWED = ['WebFetch', 'WebSearch', 'Task', 'Agent', 'Monitor', 'CronCreate', 'CronDelete', 'CronList', 'Workflow', 'EnterWorktree', 'ExitWorktree', 'SendMessage', 'PushNotification', 'Skill', 'DesignSync', 'NotebookEdit', 'RemoteTrigger', 'ScheduleWakeup', 'ListAgents', 'ReportFindings', 'TaskStop', 'ToolSearch', 'EnterPlanMode', 'ExitPlanMode'];
const dirs: string[] = [], temp: string[] = [];
let fakeBin = '', savedPath: string | undefined;
// ClaudeClient resolves `ant` on PATH before starting; hosted CI has none, so provide a stand-in.
beforeAll(() => { fakeBin = mkdtempSync(join(tmpdir(), 'claude-bin-')); writeFileSync(join(fakeBin, 'ant'), '#!/bin/sh\nexit 0\n', { mode: 0o755 }); savedPath = process.env.PATH; process.env.PATH = `${fakeBin}:${savedPath ?? ''}`; });
afterAll(() => { process.env.PATH = savedPath; rmSync(fakeBin, { recursive: true, force: true }); });
afterEach(() => {
  vi.restoreAllMocks();
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
  for (const dir of temp.splice(0)) rmSync(dir, { recursive: true, force: true });
});

const git = (cwd: string, ...args: string[]) => execFileSync('git', args, { cwd, encoding: 'utf8' });
function worktree() {
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'claude-repo-')));
  dirs.push(root);
  const main = join(root, 'main');
  mkdirSync(main);
  git(main, 'init', '-q');
  git(main, '-c', 'user.name=test', '-c', 'user.email=test@example.invalid', 'commit', '-q', '--allow-empty', '--no-gpg-sign', '-m', 'init');
  const wt = join(root, 'wt');
  git(main, 'worktree', 'add', '-q', wt, '-b', 'task');
  return { root, main: realpathSync(main), wt: realpathSync(wt) };
}
// Records every query and lets a test push SDK messages into it.
function fakeSdk() {
  const queries: any[] = [];
  const sdk = vi.fn(({ prompt, options }: { prompt: any; options: any }) => {
    const queue: unknown[] = []; let wake: (() => void) | undefined; let done = false;
    const query = {
      prompt, options,
      push(message: unknown) { queue.push(message); wake?.(); },
      interrupt: vi.fn(async () => undefined),
      close: vi.fn(() => { done = true; wake?.(); }),
      [Symbol.asyncIterator]() { return this; },
      async next() {
        while (queue.length === 0) { if (done) return { done: true, value: undefined }; await new Promise<void>(resolve => { wake = resolve; }); wake = undefined; }
        return { done: false, value: queue.shift() };
      },
      async return() { done = true; wake?.(); return { done: true, value: undefined }; },
    };
    queries.push(query);
    return query;
  });
  return { sdk, get last() { return queries.at(-1); } };
}
function setup(overrides: Record<string, unknown> = {}) {
  const { root, main, wt } = worktree();
  const dataDir = realpathSync(mkdtempSync(join(tmpdir(), 'claude-data-'))); dirs.push(dataDir);
  const callbacks = { onIdentity: vi.fn(), onMessage: vi.fn(), onRequest: vi.fn(), onCompleted: vi.fn() };
  const fake = fakeSdk();
  vi.spyOn(ClaudeClient, 'inspect').mockResolvedValue(READY);
  const client = new ClaudeClient({ cwd: wt, dataDir, model: 'claude-haiku-5-5', effort: 'xhigh', ...callbacks, ...overrides } as any, fake.sdk as any);
  return { client, fake, callbacks, root, main, wt, dataDir };
}
async function begin(ctx: ReturnType<typeof setup>, prompt = 'hello') {
  const started = await ctx.client.start(prompt);
  temp.push(ctx.fake.last.options.env.CLAUDE_CODE_TMPDIR);
  return started;
}
const canUse = (ctx: ReturnType<typeof setup>) => ctx.fake.last.options.canUseTool as (tool: string, input: Record<string, unknown>, options: { toolUseID: string; signal: AbortSignal }) => Promise<any>;
const ask = (ctx: ReturnType<typeof setup>, tool: string, input: Record<string, unknown>, id = 'tool-1') => canUse(ctx)(tool, input, { toolUseID: id, signal: new AbortController().signal });

describe('ClaudeClient options', () => {
  it('builds the complete task configuration for the SDK', async () => {
    const ctx = setup();
    const { threadId } = await begin(ctx);
    const options = ctx.fake.last.options;
    expect(threadId).toMatch(UUID);
    const tmp = options.env.CLAUDE_CODE_TMPDIR;
    expect(tmp).toMatch(/^\/tmp\/duke-[0-9a-f]{12}$/);
    expect(statSync(tmp).mode & 0o777).toBe(0o700);
    const helper = join(ctx.dataDir, 'claude', 'api-key-helper.sh');
    expect(statSync(helper).mode & 0o777).toBe(0o700);
    expect(options).toEqual({
      cwd: ctx.wt, model: 'claude-haiku-5-5', effort: 'xhigh', settingSources: [], permissionMode: 'default',
      sessionId: threadId, abortController: expect.any(AbortController),
      env: { PATH: process.env.PATH, HOME: join(ctx.dataDir, 'claude', threadId, 'home'), CLAUDE_CONFIG_DIR: join(ctx.dataDir, 'claude', threadId, 'config'), ANTHROPIC_BASE_URL: 'https://api.anthropic.com', CLAUDE_CODE_TMPDIR: tmp },
      settings: { apiKeyHelper: helper, permissions: { blockReadsOutsideWorkingDirectories: true, blockWritesOutsideWorkingDirectories: true } },
      sandbox: {
        enabled: true, failIfUnavailable: true, allowUnsandboxedCommands: false, autoAllowBashIfSandboxed: true, excludedCommands: [],
        network: { allowedDomains: [], allowLocalBinding: false, allowUnixSockets: [], strictAllowlist: true },
        filesystem: {
          denyWrite: [join(ctx.wt, '.git'), join(ctx.main, '.git'), `/tmp/claude-${uid}`, `/private/tmp/claude-${uid}`],
          denyRead: [`/tmp/claude-${uid}`, `/private/tmp/claude-${uid}`, join(homedir(), '.config', 'anthropic'), ctx.dataDir],
          allowRead: [ctx.wt],
        },
        credentials: { envVars: [{ name: 'ANTHROPIC_AUTH_TOKEN', mode: 'deny' }] },
      },
      disallowedTools: [...DISALLOWED, `Edit(/${ctx.main}/**)`],
      canUseTool: expect.any(Function),
      hooks: { PreToolUse: [{ hooks: [expect.any(Function)] }] },
    });
  });

  it('keeps tokens out of the SDK environment and the helper script', async () => {
    const saved = { token: process.env.ANTHROPIC_AUTH_TOKEN, key: process.env.ANTHROPIC_API_KEY };
    process.env.ANTHROPIC_AUTH_TOKEN = 'sk-ant-test-token'; process.env.ANTHROPIC_API_KEY = 'sk-ant-test-key';
    try {
      const ctx = setup();
      await begin(ctx);
      expect(Object.keys(ctx.fake.last.options.env).sort()).toEqual(['ANTHROPIC_BASE_URL', 'CLAUDE_CODE_TMPDIR', 'CLAUDE_CONFIG_DIR', 'HOME', 'PATH']);
      expect(JSON.stringify(ctx.fake.last.options.env)).not.toContain('sk-ant-test');
      const helper = readFileSync(join(ctx.dataDir, 'claude', 'api-key-helper.sh'), 'utf8');
      expect(helper).toContain('env -u ANTHROPIC_API_KEY -u ANTHROPIC_AUTH_TOKEN');
      expect(helper).toContain('auth print-credentials --access-token');
      expect(helper).not.toContain('sk-ant');
    } finally {
      if (saved.token === undefined) delete process.env.ANTHROPIC_AUTH_TOKEN; else process.env.ANTHROPIC_AUTH_TOKEN = saved.token;
      if (saved.key === undefined) delete process.env.ANTHROPIC_API_KEY; else process.env.ANTHROPIC_API_KEY = saved.key;
    }
  });

  it('resumes an existing session with its own folders and no new session ID', async () => {
    const threadId = '7f1c2a3e-4b5d-4e6f-8a9b-0c1d2e3f4a5b';
    const ctx = setup({ threadId });
    expect(await begin(ctx, 'follow up')).toEqual({ threadId });
    const options = ctx.fake.last.options;
    expect(options.resume).toBe(threadId);
    expect(options).not.toHaveProperty('sessionId');
    expect(options.env.HOME).toBe(join(ctx.dataDir, 'claude', threadId, 'home'));
    expect(ctx.callbacks.onIdentity).toHaveBeenCalledWith({ threadId });
  });

  it('refuses a temp base that makes CLAUDE_CODE_TMPDIR too long, without creating it', async () => {
    const base = join('/tmp', 'x'.repeat(80));
    await expect(createTaskTempDir(base)).rejects.toThrow(/too long/);
    expect(existsSync(base)).toBe(false);
  });

  it('creates a short private temp folder by default', async () => {
    const dir = await createTaskTempDir(); temp.push(dir);
    expect(dir).toMatch(/^\/tmp\/duke-[0-9a-f]{12}$/);
    expect(statSync(dir).mode & 0o777).toBe(0o700);
  });

  it('parses signed-in state from the Credentials block only', () => {
    expect(signedIn('Credentials\n  Logged in to Org\n  (active) * Profile (user_oauth)\n\nBase URL\n  (active) * env')).toBe(true);
    expect(signedIn('Credentials\n  (none)\n\nBase URL\n  (active) * env')).toBe(false);
    expect(signedIn('Credentials\n  (inactive) * Profile\n')).toBe(false);
    expect(signedIn('')).toBe(false);
  });
});

describe('ClaudeClient session', () => {
  it('maps SDK messages to callbacks and reports usage on completion', async () => {
    const ctx = setup();
    await begin(ctx);
    const q = ctx.fake.last;
    const first = await q.prompt[Symbol.asyncIterator]().next();
    expect(first.value).toEqual({ type: 'user', message: { role: 'user', content: 'hello' }, parent_tool_use_id: null });
    q.push({ type: 'assistant', message: { content: [{ type: 'text', text: 'Reading the file.' }] } });
    await vi.waitFor(() => expect(ctx.callbacks.onMessage).toHaveBeenCalledWith({ role: 'assistant', text: 'Reading the file.' }));
    await q.options.hooks.PreToolUse[0].hooks[0]({ hook_event_name: 'PreToolUse', tool_name: 'Bash', tool_input: { command: 'git status' }, tool_use_id: 't1' }, 't1', { signal: new AbortController().signal });
    expect(ctx.callbacks.onMessage).toHaveBeenLastCalledWith({ role: 'tool', text: 'git status', toolName: 'Bash' });
    q.push({ type: 'user', message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: 't1', content: 'clean' }] } });
    await vi.waitFor(() => expect(ctx.callbacks.onMessage).toHaveBeenLastCalledWith({ role: 'tool', text: 'clean' }));
    q.push({ type: 'system', subtype: 'api_retry', attempt: 1, max_retries: 3 });
    await vi.waitFor(() => expect(ctx.callbacks.onMessage).toHaveBeenLastCalledWith({ role: 'system', text: 'Claude API retry 1 of 3.' }));
    q.push({ type: 'result', subtype: 'success', is_error: false, result: 'Done.', usage: { input_tokens: 10, output_tokens: 5 } });
    await vi.waitFor(() => expect(ctx.callbacks.onCompleted).toHaveBeenCalledWith({ status: 'completed', error: undefined, tokens: 15 }));
  });

  it('caps each message and the whole turn at the output limits', async () => {
    const ctx = setup();
    await begin(ctx);
    ctx.fake.last.push({ type: 'assistant', message: { content: [{ type: 'text', text: 'a'.repeat(20_000) }] } });
    await vi.waitFor(() => expect(ctx.callbacks.onMessage).toHaveBeenCalledTimes(1));
    expect(ctx.callbacks.onMessage.mock.calls[0][0].text).toHaveLength(12_000);
  });

  it('asks AskUserQuestion through onRequest and returns the chosen answers', async () => {
    const ctx = setup();
    await begin(ctx);
    const questions = [{ question: 'Which library?', header: 'Library', options: [{ label: 'date-fns', description: '' }, { label: 'dayjs', description: '' }], multiSelect: false }];
    const pending = ask(ctx, 'AskUserQuestion', { questions }, 'q1');
    expect(ctx.callbacks.onRequest).toHaveBeenCalledWith({ id: 'q1', kind: 'question', canApprove: true, title: 'Library', detail: 'Which library?', options: [{ id: 'date-fns', label: 'date-fns' }, { id: 'dayjs', label: 'dayjs' }], questions: [{ id: '0', question: 'Which library?', options: [{ id: 'date-fns', label: 'date-fns' }, { id: 'dayjs', label: 'dayjs' }] }] });
    await ctx.client.respond('q1', 'approved', { '0': 'dayjs' });
    await expect(pending).resolves.toEqual({ behavior: 'allow', updatedInput: { questions, answers: { 'Which library?': 'dayjs' } } });

    const declined = ask(ctx, 'AskUserQuestion', { questions }, 'q2');
    await ctx.client.respond('q2', 'declined');
    await expect(declined).resolves.toEqual({ behavior: 'deny', message: 'The user declined to answer.' });

    const missing = ask(ctx, 'AskUserQuestion', { questions }, 'q3');
    await expect(ctx.client.respond('q3', 'approved', {})).rejects.toThrow('Missing answer: 0');
    await ctx.client.respond('q3', 'declined');
    await missing;
  });

  it('denies escalation, network and out-of-worktree access without asking the user', async () => {
    const ctx = setup();
    await begin(ctx);
    await expect(ask(ctx, 'Bash', { command: 'curl https://example.com', dangerouslyDisableSandbox: true })).resolves.toMatchObject({ behavior: 'deny' });
    await expect(ask(ctx, 'SandboxNetworkAccess', { host: 'example.com' })).resolves.toMatchObject({ behavior: 'deny' });
    await expect(ask(ctx, 'Write', { file_path: join(ctx.root, 'outside.txt') })).resolves.toMatchObject({ behavior: 'deny' });
    await expect(ask(ctx, 'Edit', { file_path: join(ctx.wt, '.git', 'config') })).resolves.toMatchObject({ behavior: 'deny' });
    await expect(ask(ctx, 'Read', { file_path: join(ctx.main, '.git', 'config') })).resolves.toMatchObject({ behavior: 'deny' });
    await expect(ask(ctx, 'Write', { file_path: join(ctx.wt, 'notes.txt') })).resolves.toEqual({ behavior: 'allow', updatedInput: { file_path: join(ctx.wt, 'notes.txt') } });
    await expect(ask(ctx, 'Bash', { command: 'git status' })).resolves.toEqual({ behavior: 'allow', updatedInput: { command: 'git status' } });
    expect(ctx.callbacks.onRequest).not.toHaveBeenCalled();
    await expect(ctx.client.respond('bash-escalation', 'approved')).rejects.toThrow('Request expired');
  });

  it('interrupts the active turn and reports it as interrupted', async () => {
    const ctx = setup();
    await begin(ctx);
    await ctx.client.interrupt();
    expect(ctx.fake.last.interrupt).toHaveBeenCalledTimes(1);
    ctx.fake.last.push({ type: 'result', subtype: 'error_during_execution', is_error: true, errors: [], usage: { input_tokens: 3, output_tokens: 2 } });
    await vi.waitFor(() => expect(ctx.callbacks.onCompleted).toHaveBeenCalledWith({ status: 'interrupted', error: undefined, tokens: 5 }));
    await expect(ctx.client.interrupt()).rejects.toThrow('No active turn');
  });

  it('sends follow-up messages on the open query', async () => {
    const ctx = setup();
    await begin(ctx);
    const reader = ctx.fake.last.prompt[Symbol.asyncIterator]();
    expect((await reader.next()).value.message.content).toBe('hello');
    await ctx.client.send('and then this');
    expect((await reader.next()).value.message.content).toBe('and then this');
  });

  it('closes the query, aborts it, removes the temp folder and refuses further use', async () => {
    const ctx = setup();
    await begin(ctx);
    const tmp = ctx.fake.last.options.env.CLAUDE_CODE_TMPDIR;
    const signal = ctx.fake.last.options.abortController.signal;
    ctx.client.close();
    expect(signal.aborted).toBe(true);
    await vi.waitFor(() => expect(existsSync(tmp)).toBe(false));
    await expect(ctx.client.send('late')).rejects.toThrow('closed');
    await expect(ctx.client.start('again')).rejects.toThrow('closed');
    expect(ctx.callbacks.onCompleted).not.toHaveBeenCalled();
  });
});
