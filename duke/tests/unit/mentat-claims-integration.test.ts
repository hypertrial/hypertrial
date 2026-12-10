import { fakeClaude } from './fake-claude';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { execFileSync, spawn, spawnSync, type ChildProcess } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';
import { format } from 'node:util';
import { fileURLToPath } from 'node:url';
import { createApp } from '../../packages/server/src/index';
import { CodexClient } from '../../packages/server/src/codex';
import { inTreeMentat } from '../../packages/server/src/bridge';
import { fakeMentat } from './mentat-home';

// Duke serves the real in-tree Mentat bridge through the fake-keychain-notion wrapper, which swaps the Keychain for the
// fake `security` and Notion for tests/fake_notion.py. Nothing here reaches the real Keychain or api.notion.com.
const repoRoot = fileURLToPath(new URL('../../../', import.meta.url));
const python = join(repoRoot, '.venv', 'bin', 'python');
const wrapper = fakeMentat;
const fakeCodexDir = fileURLToPath(new URL('../fixtures/fake-codex', import.meta.url));

const ORIGIN = 'http://127.0.0.1:4316', HOST = '127.0.0.1:4316';
const TOKEN = 'ntn_Q7vXk2Lp9Zr4Tm8Wc1Hd6Ny3Bf5Gs0JaRe';
const PAGE_ID = '3a1f0c5e-9b7d-4e2a-8f6c-1b0d9e8a7f65';
const PAGE_URL = 'https://www.notion.so/Claims-Spec-3a1f0c5e9b7d4e2a8f6c1b0d9e8a7f65';
// A page the Claims Spec has never been published to: the divider follows the source paragraph directly.
const SEED = { [PAGE_ID]: 'Source: working-tree draft\n\n---\n' };

// The demo clamp contract (packages/server/src/demo.ts shape). The formal and behavior entries are required by the schema.
const CONTRACT = {
  version: 1,
  claims: [{ id: 'clamp', statement: 'Map integer inputs to 0 through 2 and preserve values already in range.', assumptions: ['Inputs are integers from -3 through 3.'] }],
  formal: [{ id: 'clamp-model', claim: 'clamp', engine: 'z3', source: 'clamp.smt2', expected: 'unsat', counterexample: 'counterexample.smt2' }],
  behavior: [{ id: 'clamp-cli', claim: 'clamp', argv: ['/bin/sh', '{checks}/check.sh'], artifacts: ['counterexample.txt'] }],
  docker_image: 'alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412',
};

const git = (cwd: string, ...args: string[]) =>
  execFileSync('git', ['-C', cwd, '-c', 'user.name=Duke Test', '-c', 'user.email=duke-test@example.invalid', '-c', 'commit.gpgsign=false', ...args], { encoding: 'utf8' }).trim();

// Writes the contract, commits it, then renders and commits .mentat/claims.md, so the Claims Spec is in sync at HEAD.
function makeRepo(root: string, home: string) {
  mkdirSync(join(root, '.mentat'), { recursive: true });
  writeFileSync(join(root, '.mentat', 'contract.json'), JSON.stringify(CONTRACT, null, 2) + '\n');
  git(root, 'init', '-q', '-b', 'main');
  git(root, 'add', '-A');
  git(root, 'commit', '-qm', 'Base: clamp contract');
  const render = spawnSync(wrapper, ['--state', join(home, 'render-state'), 'claims', 'render', '--repo', root, '--json'], { encoding: 'utf8', env: { PATH: process.env.PATH, HOME: home } });
  expect(render.status, render.stdout + render.stderr).toBe(0);
  git(root, 'add', '-A');
  git(root, 'commit', '-qm', 'Render the Claims Spec');
}

function filesUnder(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap(entry => {
    const path = join(dir, entry.name);
    return entry.isDirectory() ? filesUnder(path) : entry.isFile() ? [path] : [];
  });
}

const savedHome = process.env.HOME, savedPath = process.env.PATH;
let dirs: string[] = [], cleanups: (() => void)[] = [], server: ReturnType<typeof createApp> | undefined;
let notion: ChildProcess | undefined;

afterEach(() => {
  vi.restoreAllMocks();
  server?.close(); server = undefined;
  notion?.kill('SIGTERM'); notion = undefined;
  for (const cleanup of cleanups.splice(0).reverse()) cleanup();
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
  if (savedHome === undefined) delete process.env.HOME; else process.env.HOME = savedHome;
  if (savedPath === undefined) delete process.env.PATH; else process.env.PATH = savedPath;
});

function tempDir(prefix: string): string {
  // Under /tmp, as the bridge's unix socket paths must stay under macOS's 104-byte limit.
  const dir = realpathSync(mkdtempSync(join('/tmp', prefix)));
  dirs.push(dir);
  return dir;
}

// The fake Notion prints its port once it is listening. Its requests stay in its process, so the test reads pages over HTTP.
function startFakeNotion(seedPath: string): Promise<{ api: string }> {
  notion = spawn(python, ['-m', 'tests.fake_notion', '--seed', seedPath], { cwd: repoRoot, stdio: ['ignore', 'pipe', 'pipe'] });
  return new Promise((resolve, reject) => {
    let out = '';
    notion!.stdout!.setEncoding('utf8');
    notion!.stdout!.on('data', (chunk: string) => {
      out += chunk;
      const line = out.split('\n')[0];
      if (/^[0-9]+$/.test(line)) resolve({ api: `http://127.0.0.1:${line}/v1` });
    });
    notion!.on('error', reject);
    notion!.on('exit', code => reject(new Error(`fake Notion exited with ${code}`)));
  });
}

describe.skipIf(!existsSync(inTreeMentat) || !existsSync(python))('Mentat claims integration (Duke, real bridge, fake Keychain and Notion)', () => {
  it('sets the token, renders, checks stale, publishes, checks in sync, clears, and refuses a check without leaking the token', async () => {
    const home = tempDir('duke-claims-home-'), dataDir = tempDir('duke-claims-data-'), repo = tempDir('duke-claims-repo-');
    const seedDir = tempDir('duke-claims-seed-');
    const seedPath = join(seedDir, 'pages.json');
    writeFileSync(seedPath, JSON.stringify(SEED));

    // The bridge child inherits HOME and PATH only. The fake codex answers Mentat's probes, so no real Codex runs.
    // Mentat's Claude status runs `ant auth status`; a stub ahead of the real CLI keeps `ant` out of the test.
    const antDir = tempDir('duke-claims-ant-');
    writeFileSync(join(antDir, 'ant'), '#!/bin/sh\necho "No credentials."\n', { mode: 0o700 });
    process.env.HOME = home;
    process.env.PATH = `${fakeCodexDir}${delimiter}${antDir}${delimiter}${savedPath ?? ''}`;
    const { api } = await startFakeNotion(seedPath);
    writeFileSync(join(home, 'fake-notion.api'), api + '\n');

    makeRepo(repo, home);
    vi.spyOn(CodexClient, 'inspect').mockResolvedValue({ models: [], authenticated: false, sandboxSupported: false, version: 'test', detail: 'Test fixture: native runtime unavailable.' });
    const logs: string[] = [];
    for (const level of ['log', 'info', 'warn', 'error', 'debug'] as const) vi.spyOn(console, level).mockImplementation((...args: unknown[]) => { logs.push(format(...args)); });

    const instance = createApp({ dataDir, origin: ORIGIN, host: HOST, mentatBin: wrapper, claude: fakeClaude });
    server = instance;
    const responses: string[] = [];
    const sessionResponse = await instance.app.request('/api/v1/launch', { method: 'POST', headers: { host: HOST, origin: ORIGIN, 'content-type': 'application/json' }, body: JSON.stringify({ nonce: instance.sessions.issueNonce() }) });
    const cookie = sessionResponse.headers.get('set-cookie')!.split(';')[0];
    const csrf = (await sessionResponse.json() as { csrfToken: string }).csrfToken;

    // Each call goes through the real middleware (Host, Origin, session and CSRF). Every body is kept for the leak scan.
    const call = async (method: string, path: string, body?: unknown) => {
      const response = await instance.app.request(path, {
        method,
        headers: { host: HOST, cookie, ...(method === 'GET' ? {} : { origin: ORIGIN, 'x-csrf-token': csrf, 'content-type': 'application/json' }) },
        body: body === undefined ? undefined : JSON.stringify(body),
      });
      const text = await response.text();
      responses.push(text);
      return { status: response.status, json: text ? JSON.parse(text) : undefined };
    };
    const pageMarkdown = async () => {
      const response = await fetch(`${api}/pages/${PAGE_ID}/markdown?markdown_version=v2`, { headers: { 'Notion-Version': '2026-03-11' } });
      return (await response.json() as { markdown: string }).markdown;
    };

    // The token is unset: system status says so, and only {set, last4} ever leaves the bridge.
    expect((await call('GET', '/api/v1/system')).json.notionToken).toEqual({ set: false, last4: null });

    const set = await call('PUT', '/api/v1/settings/notion-token', { token: TOKEN });
    expect(set).toMatchObject({ status: 200, json: { set: true, last4: TOKEN.slice(-4) } });
    expect((await call('GET', '/api/v1/system')).json.notionToken).toEqual({ set: true, last4: TOKEN.slice(-4) });
    // Positive control: the fake Keychain holds the token, so the leak scan below would find it if Duke or the bridge kept it.
    expect(readFileSync(join(home, 'keychain.json')).includes(TOKEN)).toBe(true);

    const created = await call('POST', '/api/v1/projects', { path: repo });
    expect(created.status).toBe(201);
    const projectId: string = created.json.id, base: string = created.json.baseRevision;
    expect((await call('GET', `/api/v1/projects/${projectId}/claims`)).json).toMatchObject({ base, claims: 1, inSync: true, page: null });

    // Runs a claims operation to its receipt. Check and publish return 202 and finish in the bridge.
    const claimsOperation = async (action: 'check' | 'publish') => {
      const started = await call('POST', `/api/v1/projects/${projectId}/claims/${action}`, { page: PAGE_URL });
      expect(started.status).toBe(202);
      let receipt: { status: string; kind: string; result?: unknown } = { status: 'running', kind: '' };
      await vi.waitFor(async () => {
        receipt = (await call('GET', `/api/v1/operations/${started.json.operationId}`)).json;
        expect(receipt.status).not.toBe('running');
      }, { timeout: 120_000, interval: 500 });
      expect(receipt).toMatchObject({ status: 'completed', kind: `claims.${action}` });
      return receipt.result;
    };

    // The seeded page has no Claims Spec, so it is stale.
    const stale = { local: 'pass', notion: 'violation', pageId: PAGE_ID, detail: 'Notion Claims Spec is missing or stale' };
    expect(await claimsOperation('check')).toEqual(stale);
    expect(await pageMarkdown()).toBe(SEED[PAGE_ID]);

    // Publish writes the rendered spec at the committed base. A second check finds the page in sync and writes nothing.
    const inSync = { local: 'pass', notion: 'pass', pageId: PAGE_ID, detail: 'Notion Claims Spec is in sync' };
    expect(await claimsOperation('publish')).toEqual(inSync);
    const published = await pageMarkdown();
    expect(published).toContain(`Source commit: \`${base}\` · 1 claim`);
    expect(await claimsOperation('check')).toEqual(inSync);
    expect(await pageMarkdown()).toBe(published);
    expect((await call('GET', `/api/v1/projects/${projectId}/claims`)).json.page).toBe(PAGE_URL);

    // Clearing the token makes a check fail before the bridge contacts Notion.
    expect((await call('DELETE', '/api/v1/settings/notion-token')).json).toEqual({ set: false, last4: null });
    expect((await call('GET', '/api/v1/system')).json.notionToken).toEqual({ set: false, last4: null });
    const refused = await call('POST', `/api/v1/projects/${projectId}/claims/check`, { page: PAGE_URL });
    expect(refused).toMatchObject({ status: 409, json: { error: 'Set the Notion token in Setup or with mentat settings notion-token set' } });
    expect(await pageMarkdown()).toBe(published);

    // Leak scan: Duke's data directory (SQLite, WAL, bridge state), the rest of the test HOME (the queue, the bridge's
    // stderr), HTTP bodies and console output. The fake Keychain's own store and call log hold the token by design, so they are skipped.
    const keychainFiles = new Set([join(home, 'keychain.json'), join(home, 'keychain.log')]);
    const scanned = [...filesUnder(dataDir), ...filesUnder(home).filter(file => !keychainFiles.has(file))];
    expect(scanned).toContain(join(dataDir, 'duke.sqlite'));
    expect(scanned).toContain(join(home, 'bridge-stderr.log'));
    expect(scanned.filter(file => readFileSync(file).includes(TOKEN))).toEqual([]);
    expect(responses.some(text => text.includes(TOKEN))).toBe(false);
    expect(logs.some(text => text.includes(TOKEN))).toBe(false);
  }, 300_000);
});
