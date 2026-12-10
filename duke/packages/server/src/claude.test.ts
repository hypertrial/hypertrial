import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, statSync, symlinkSync, writeFileSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { isAbsolute, join } from 'node:path';
import { ClaudeClient, createTaskTempDir, runSandboxProbe, signedIn, sweepStaleTempDirs } from './claude';

const uid = process.getuid!();
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const READY = { models: [], authenticated: true, version: 'claude-agent-sdk 0.3.337', sandboxSupported: true, detail: 'verified' };
const SPEC = new URL('../../../../docs/specifications/duke-new-task-claude.md', import.meta.url);
// The tool lists come from the specification, so the test keeps no copy of them.
function specList(name: string): string[] {
  const match = new RegExp(`<!-- ${name}:start -->\\n([\\s\\S]*?)\\n\\s*<!-- ${name}:end -->`).exec(readFileSync(SPEC, 'utf8'));
  if (!match) throw new Error(`specification block ${name} is missing`);
  return match[1].trim().split(/\s+/);
}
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
function worktree(nested = false) {
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'claude-repo-')));
  dirs.push(root);
  const main = join(root, 'main');
  mkdirSync(main);
  git(main, 'init', '-q');
  git(main, '-c', 'user.name=test', '-c', 'user.email=test@example.invalid', 'commit', '-q', '--allow-empty', '--no-gpg-sign', '-m', 'init');
  const wt = nested ? join(main, 'nested-wt') : join(root, 'wt');
  git(main, 'worktree', 'add', '-q', wt, '-b', 'task');
  return { root, main: realpathSync(main), wt: realpathSync(wt) };
}
// Records every query and lets a test push SDK messages into it. Aborting a query ends it, as the SDK does.
function fakeSdk() {
  const queries: any[] = [];
  const sdk = vi.fn(({ prompt, options }: { prompt: any; options: any }) => {
    const queue: unknown[] = []; let wake: (() => void) | undefined; let done = false;
    options.abortController?.signal.addEventListener('abort', () => { done = true; wake?.(); });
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
function setup(overrides: Record<string, unknown> = {}, nested = false) {
  const { root, main, wt } = worktree(nested);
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
const ask = (ctx: ReturnType<typeof setup>, tool: string, input: Record<string, unknown>, id = 'tool-1', signal = new AbortController().signal) => canUse(ctx)(tool, input, { toolUseID: id, signal });
const result = (overrides: Record<string, unknown> = {}) => ({ type: 'result', subtype: 'success', is_error: false, result: 'Done.', usage: { input_tokens: 3, output_tokens: 2 }, ...overrides });

describe('ClaudeClient options', () => {
  it('builds the complete task configuration for the SDK', async () => {
    const ctx = setup();
    const { threadId, turnId } = await begin(ctx);
    const { sandbox, ...options } = ctx.fake.last.options;
    expect(threadId).toMatch(UUID);
    expect(turnId).toMatch(UUID);
    const tmp = ctx.fake.last.options.env.CLAUDE_CODE_TMPDIR;
    expect(tmp).toMatch(new RegExp(`^/tmp/duke-${process.pid}-[0-9a-f]{12}$`));
    expect(statSync(tmp).mode & 0o777).toBe(0o700);
    const helper = join(ctx.dataDir, 'claude', 'api-key-helper.sh');
    expect(statSync(helper).mode & 0o777).toBe(0o700);
    expect(options).toEqual({
      cwd: ctx.wt, model: 'claude-haiku-5-5', effort: 'xhigh', settingSources: [], permissionMode: 'default',
      tools: specList('tools'),
      sessionId: threadId, abortController: expect.any(AbortController),
      env: { PATH: process.env.PATH, HOME: join(ctx.dataDir, 'claude', threadId, 'home'), CLAUDE_CONFIG_DIR: join(ctx.dataDir, 'claude', threadId, 'config'), ANTHROPIC_BASE_URL: 'https://api.anthropic.com', CLAUDE_CODE_TMPDIR: tmp },
      settings: { apiKeyHelper: helper, permissions: { blockReadsOutsideWorkingDirectories: true, blockWritesOutsideWorkingDirectories: true } },
      disallowedTools: [...specList('disallowed-tools'), `Edit(/${ctx.main}/**)`],
      canUseTool: expect.any(Function),
      hooks: { PreToolUse: [{ hooks: [expect.any(Function)] }] },
    });
    expect(sandbox).toEqual({
      enabled: true, failIfUnavailable: true, allowUnsandboxedCommands: false, autoAllowBashIfSandboxed: true, excludedCommands: [],
      network: { allowedDomains: [], allowLocalBinding: false, allowUnixSockets: [], strictAllowlist: true },
      filesystem: expect.any(Object),
      credentials: { envVars: [{ name: 'ANTHROPIC_AUTH_TOKEN', mode: 'deny' }] },
    });
    const toolchains = [...new Set((process.env.PATH ?? '').split(':').filter(dir => isAbsolute(dir) && dir !== homedir() && (dir.startsWith(homedir() + '/'))))];
    expect(sandbox.filesystem).toEqual({
      denyWrite: [join(ctx.wt, '.git'), join(ctx.main, '.git'), `/tmp/claude-${uid}`, `/private/tmp/claude-${uid}`],
      denyRead: [...new Set(['/tmp', '/private/tmp', realpathSync(tmpdir()), homedir(), join(homedir(), '.config', 'anthropic'), ctx.dataDir])],
      allowRead: [...new Set([ctx.wt, join(ctx.main, '.git'), tmp, realpathSync(tmp), ...toolchains])],
    });
  });

  it('keeps Edit allowed for a worktree nested inside the main repository', async () => {
    const ctx = setup({}, true);
    await begin(ctx);
    expect(ctx.fake.last.options.disallowedTools).toEqual(specList('disallowed-tools'));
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

  it('writes the helper through a staging name, leaving no partial file behind', async () => {
    const ctx = setup();
    await begin(ctx);
    expect(readdirSync(join(ctx.dataDir, 'claude')).filter(name => name.endsWith('.tmp'))).toEqual([]);
  });

  it('resumes an existing session with its own folders and no new session ID', async () => {
    const threadId = '7f1c2a3e-4b5d-4e6f-8a9b-0c1d2e3f4a5b';
    const ctx = setup({ threadId });
    const started = await begin(ctx, 'follow up');
    expect(started).toEqual({ threadId, turnId: expect.stringMatching(UUID) });
    const options = ctx.fake.last.options;
    expect(options.resume).toBe(threadId);
    expect(options).not.toHaveProperty('sessionId');
    expect(options.env.HOME).toBe(join(ctx.dataDir, 'claude', threadId, 'home'));
    expect(ctx.callbacks.onIdentity).toHaveBeenCalledWith({ threadId, turnId: started.turnId });
  });

  it('refuses a temp base that makes CLAUDE_CODE_TMPDIR too long, without creating it', async () => {
    const base = join('/tmp', 'x'.repeat(80));
    await expect(createTaskTempDir(base)).rejects.toThrow(/too long/);
    expect(existsSync(base)).toBe(false);
  });

  it('creates a short private temp folder by default', async () => {
    const dir = await createTaskTempDir(); temp.push(dir);
    expect(dir).toMatch(new RegExp(`^/tmp/duke-${process.pid}-[0-9a-f]{12}$`));
    expect(statSync(dir).mode & 0o777).toBe(0o700);
  });

  it('removes stale temp folders of exited processes only, and only folders this user owns', async () => {
    const base = mkdtempSync(join(tmpdir(), 'claude-sweep-')); dirs.push(base);
    const dead = `duke-2147483646-${'a'.repeat(12)}`, alive = `duke-${process.pid}-${'b'.repeat(12)}`, other = 'notes';
    mkdirSync(join(base, dead)); mkdirSync(join(base, alive)); mkdirSync(join(base, other));
    await sweepStaleTempDirs(base);
    expect(existsSync(join(base, dead))).toBe(false);
    expect(existsSync(join(base, alive))).toBe(true);
    expect(existsSync(join(base, other))).toBe(true);
  });

  it('parses signed-in state from the Credentials block only', () => {
    expect(signedIn('Credentials\n  Logged in to Org\n  (active) * Profile (user_oauth)\n\nBase URL\n  (active) * env')).toBe(true);
    expect(signedIn('Credentials\n  (none)\n\nBase URL\n  (active) * env')).toBe(false);
    expect(signedIn('Credentials\n  (inactive) * Profile\n')).toBe(false);
    expect(signedIn('')).toBe(false);
  });
});

describe('ClaudeClient path guard and tools', () => {
  it('denies symlinks and .git names that resolve outside the worktree or into .git', async () => {
    const ctx = setup();
    await begin(ctx);
    const outside = join(ctx.root, 'outside.txt'); writeFileSync(outside, 'outside');
    symlinkSync(outside, join(ctx.wt, 'link-out'));
    symlinkSync(join(ctx.dataDir, 'claude', 'api-key-helper.sh'), join(ctx.wt, 'link-helper'));
    symlinkSync(join(ctx.main, '.git', 'config'), join(ctx.wt, 'link-config'));
    writeFileSync(join(ctx.wt, 'read.txt'), 'inside'); symlinkSync(join(ctx.wt, 'read.txt'), join(ctx.wt, 'link-in'));
    await expect(ask(ctx, 'Write', { file_path: join(ctx.wt, 'link-out') })).resolves.toMatchObject({ behavior: 'deny' });
    await expect(ask(ctx, 'Write', { file_path: join(ctx.wt, 'link-helper') })).resolves.toMatchObject({ behavior: 'deny' });
    await expect(ask(ctx, 'Edit', { file_path: join(ctx.wt, 'link-config') })).resolves.toMatchObject({ behavior: 'deny' });
    await expect(ask(ctx, 'Write', { file_path: join(ctx.wt, '.GIT', 'hooks', 'post-commit') })).resolves.toMatchObject({ behavior: 'deny' });
    await expect(ask(ctx, 'Write', { file_path: join(ctx.wt, 'sub', '.git') })).resolves.toMatchObject({ behavior: 'deny' });
    await expect(ask(ctx, 'Write', { file_path: join(ctx.wt, 'link-in') })).resolves.toEqual({ behavior: 'allow', updatedInput: { file_path: join(ctx.wt, 'link-in') } });
  });

  it('refuses tools outside the allowlist before any path check', async () => {
    const ctx = setup();
    await begin(ctx);
    await expect(ask(ctx, 'Glob', { pattern: '*', path: ctx.wt })).resolves.toMatchObject({ behavior: 'deny' });
    await expect(ask(ctx, 'WebFetch', { url: 'https://example.com' })).resolves.toMatchObject({ behavior: 'deny' });
    await expect(ask(ctx, 'Bash', { command: 'git status' })).resolves.toMatchObject({ behavior: 'allow' });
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
    q.push(result());
    await vi.waitFor(() => expect(ctx.callbacks.onCompleted).toHaveBeenCalledWith({ status: 'completed', error: undefined, tokens: 5 }));
  });

  it('reports zero tokens when a result has no usage', async () => {
    const ctx = setup();
    await begin(ctx);
    ctx.fake.last.push(result({ usage: undefined }));
    await vi.waitFor(() => expect(ctx.callbacks.onCompleted).toHaveBeenCalledWith({ status: 'completed', error: undefined, tokens: 0 }));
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

  it('denies a pending question when its request is aborted, and then it has expired', async () => {
    const ctx = setup();
    await begin(ctx);
    const questions = [{ question: 'Which library?', options: [{ label: 'dayjs' }] }];
    const controller = new AbortController();
    const pending = ask(ctx, 'AskUserQuestion', { questions }, 'q4', controller.signal);
    controller.abort();
    await expect(pending).resolves.toEqual({ behavior: 'deny', message: 'The request was cancelled.' });
    await expect(ctx.client.respond('q4', 'approved', { '0': 'dayjs' })).rejects.toThrow('Request expired');
  });

  it('answers pending questions with a denial before the turn is interrupted', async () => {
    const ctx = setup();
    await begin(ctx);
    const pending = ask(ctx, 'AskUserQuestion', { questions: [{ question: 'Which library?', options: [{ label: 'dayjs' }] }] }, 'q5');
    let settledAtInterrupt: boolean | undefined;
    let settled = false; void pending.then(() => { settled = true; });
    ctx.fake.last.interrupt.mockImplementation(async () => { await new Promise(resolve => setTimeout(resolve, 0)); settledAtInterrupt = settled; });
    await ctx.client.interrupt();
    expect(settledAtInterrupt).toBe(true);
    await expect(pending).resolves.toEqual({ behavior: 'deny', message: 'The turn was interrupted.' });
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

  it('clears the interrupting flag when the interrupt call fails', async () => {
    const ctx = setup();
    await begin(ctx);
    ctx.fake.last.interrupt.mockRejectedValueOnce(new Error('control channel closed'));
    await expect(ctx.client.interrupt()).rejects.toThrow('control channel closed');
    ctx.fake.last.push(result());
    await vi.waitFor(() => expect(ctx.callbacks.onCompleted).toHaveBeenCalledWith({ status: 'completed', error: undefined, tokens: 5 }));
  });

  it('gives each turn its own ID, so Stop on turn 2 is not Stop on turn 1', async () => {
    const ctx = setup();
    const { turnId: first } = await begin(ctx);
    await ctx.client.interrupt();
    ctx.fake.last.push(result({ subtype: 'error_during_execution', is_error: true, errors: [] }));
    await vi.waitFor(() => expect(ctx.callbacks.onCompleted).toHaveBeenCalledTimes(1));
    await ctx.client.send('next turn');
    const second = ctx.callbacks.onIdentity.mock.calls.at(-1)![0].turnId;
    expect(second).toMatch(UUID);
    expect(second).not.toBe(first);
    await ctx.client.interrupt();
    ctx.fake.last.push(result({ subtype: 'error_during_execution', is_error: true, errors: [] }));
    await vi.waitFor(() => expect(ctx.callbacks.onCompleted).toHaveBeenCalledTimes(2));
    expect(ctx.callbacks.onIdentity).toHaveBeenCalledTimes(2);
  });

  it('holds a message sent during a turn and runs it after the turn result, without completing the turn', async () => {
    const ctx = setup();
    await begin(ctx);
    const reader = ctx.fake.last.prompt[Symbol.asyncIterator]();
    expect((await reader.next()).value.message.content).toBe('hello');
    await ctx.client.send('and then this');
    ctx.fake.last.push(result({ usage: { input_tokens: 3, output_tokens: 2 } }));
    // The held message is pushed as the turn's first result arrives, so the turn is still open and capture has not started.
    expect((await reader.next()).value.message.content).toBe('and then this');
    expect(ctx.callbacks.onCompleted).not.toHaveBeenCalled();
    ctx.fake.last.push(result({ usage: { input_tokens: 4, output_tokens: 1 } }));
    await vi.waitFor(() => expect(ctx.callbacks.onCompleted).toHaveBeenCalledTimes(1));
    expect(ctx.callbacks.onCompleted).toHaveBeenCalledWith({ status: 'completed', error: undefined, tokens: 10 });
  });

  it('does not run a message held behind a stopped turn, and says so in the log', async () => {
    const ctx = setup();
    await begin(ctx);
    await ctx.client.send('queued during the turn');
    await ctx.client.interrupt();
    ctx.fake.last.push(result({ subtype: 'error_during_execution', is_error: true, errors: [] }));
    await vi.waitFor(() => expect(ctx.callbacks.onCompleted).toHaveBeenCalledWith(expect.objectContaining({ status: 'interrupted' })));
    expect(ctx.callbacks.onMessage).toHaveBeenCalledWith({ role: 'system', text: '1 message(s) sent during this turn were not run.' });
  });

  it('sends follow-up messages on the open query after a completed turn', async () => {
    const ctx = setup();
    await begin(ctx);
    ctx.fake.last.push(result());
    await vi.waitFor(() => expect(ctx.callbacks.onCompleted).toHaveBeenCalledTimes(1));
    await ctx.client.send('and then this');
    const reader = ctx.fake.last.prompt[Symbol.asyncIterator]();
    expect((await reader.next()).value.message.content).toBe('hello');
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

  it('leaves no temp folder behind when it is closed during start', async () => {
    const ctx = setup();
    const ours = () => readdirSync('/tmp').filter(name => name.startsWith(`duke-${process.pid}-`));
    const before = new Set(ours());
    const started = ctx.client.start('hello');
    ctx.client.close();
    await expect(started).rejects.toThrow('closed');
    await new Promise(resolve => setTimeout(resolve, 200));
    expect(ours().filter(name => !before.has(name))).toEqual([]);
  });
});

describe('readiness probe', () => {
  // The Seatbelt sandbox and its probe exist only on macOS; elsewhere the probe reports that without a turn.
  const macOS = process.platform === 'darwin';
  it.runIf(!macOS)('reports that the sandbox needs macOS without running a turn', async () => {
    const sdk = vi.fn();
    await expect(runSandboxProbe(sdk as any, 1000)).resolves.toMatchObject({ ok: false, detail: 'Restricted native sandbox is supported only on macOS.' });
    expect(sdk).not.toHaveBeenCalled();
  });

  // A query that never answers and ends when it is aborted, as a stalled CLI or helper would.
  const stalled = vi.fn(({ options }: { options: any }) => (async function* () {
    await new Promise<void>(resolve => options.abortController.signal.addEventListener('abort', () => resolve(), { once: true }));
  })());
  const yields = (...messages: unknown[]) => vi.fn(() => (async function* () { for (const message of messages) yield message; })());

  it.skipIf(!macOS)('a probe that never answers times out and throws instead of returning a verdict', async () => {
    await expect(runSandboxProbe(stalled as any, 1000)).rejects.toThrow('no result after 1 s');
  });

  it.skipIf(!macOS)('a probe whose turn ends in an error result throws', async () => {
    await expect(runSandboxProbe(yields(result({ subtype: 'error_during_execution', is_error: true, errors: ['boom'] })) as any, 5000)).rejects.toThrow('ended without a success result (error_during_execution)');
  });

  it.skipIf(!macOS)('a probe that does not run its command as written throws rather than reporting a verdict', async () => {
    await expect(runSandboxProbe(yields(result()) as any, 5000)).rejects.toThrow('did not run the probe command as written');
  });

  it('caches a verdict, and bounds automatic retries of a probe that could not run', async () => {
    vi.useFakeTimers({ toFake: ['Date'] });
    vi.setSystemTime(new Date('2026-12-10T00:00:00Z'));
    const run = vi.fn().mockRejectedValue(new Error('timed out'));
    const saved = ClaudeClient.runProbe;
    ClaudeClient.runProbe = run;
    const state = ClaudeClient as unknown as { sandbox?: unknown; probing?: unknown; probeFailures: number; probeRetryAt: number; probeError: string; sandboxProbe(manual: boolean): Promise<unknown> };
    const attempt = (manual = false) => state.sandboxProbe(manual);
    try {
      await expect(attempt()).rejects.toThrow('timed out');                     // attempt 1
      await expect(attempt()).rejects.toThrow('retrying automatically');        // backoff holds it, no new run
      expect(run).toHaveBeenCalledTimes(1);
      vi.setSystemTime(Date.now() + 30_000);
      await expect(attempt()).rejects.toThrow('timed out');                     // attempt 2
      vi.setSystemTime(Date.now() + 120_000);
      await expect(attempt()).rejects.toThrow('timed out');                     // attempt 3
      vi.setSystemTime(Date.now() + 600_000);
      await expect(attempt()).rejects.toThrow('automatic attempts are used up');
      expect(run).toHaveBeenCalledTimes(3);
      expect(ClaudeClient.probeExhausted).toBe(true);
      run.mockResolvedValueOnce({ ok: true, detail: 'passed' });
      await expect(attempt(true)).resolves.toEqual({ ok: true, detail: 'passed' }); // manual re-check runs once more
      await expect(attempt()).resolves.toEqual({ ok: true, detail: 'passed' });     // verdict is cached
      expect(run).toHaveBeenCalledTimes(4);
      expect(ClaudeClient.probeExhausted).toBe(false);
    } finally {
      ClaudeClient.runProbe = saved;
      Object.assign(state, { sandbox: undefined, probing: undefined, probeFailures: 0, probeRetryAt: 0, probeError: '' });
      vi.useRealTimers();
    }
  });
});
