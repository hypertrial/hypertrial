import { afterEach, describe, expect, it, vi } from 'vitest';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { execFileSync } from 'node:child_process';
import { createApp } from '../src/index';
import { CoreError, CoreNotSent } from '../src/bridge';

const HOST = '127.0.0.1:4310', ORIGIN = `http://${HOST}`;
const pin = { version: '0.1.3.dev0', packageDigest: 'a'.repeat(64) };
const runner = { state: 'stopped', mounts: 'unshared', versions: {}, detail: 'The runner is stopped.', next: 'start_runner' };
const lean = { version: '4.35.0', imageId: null, next: 'build_lean_image' }, z3 = { version: '5.5.0', imageId: null, next: 'build_z3_image' };
const builtImage = { imageId: `sha256:${'8'.repeat(64)}`, version: '5.5.0', archiveSha256: 'c'.repeat(64), dockerfileSha256: 'd'.repeat(64) };
const directories: string[] = [];
afterEach(() => { vi.restoreAllMocks(); for (const path of directories.splice(0)) rmSync(path, { recursive: true, force: true }); });
function temp() { const path = mkdtempSync(join(tmpdir(), 'duke-test-')); directories.push(path); return path; }

// The bridge answers the methods Duke keeps, with the paired identity and a stopped runner.
function setup() {
  const server = createApp({ dataDir: temp(), origin: ORIGIN, host: HOST, coreBin: '/missing/hypertrial' });
  // Receipts a test sets by operation ID; other operations are completed runner starts.
  const receipts = new Map<string, unknown>();
  const call = vi.spyOn(server.service.bridge, 'call').mockImplementation(async (method: string, params: Record<string, unknown> = {}) => {
    if (method === 'initialize') return { protocol: 3, instanceId: 'test', core: pin };
    if (method === 'system.status') return { core: pin, runner, apiKey: { set: false, last4: null }, claude: { ready: false, detail: 'No Claude sign-in or API key: run ant auth login, or add an API key in Settings', models: [] }, lean, z3 };
    if (method === 'runner.start' || method === 'runner.image.build') return { operationId: params.operationId };
    if (method === 'operation.get') return receipts.get(String(params.operationId)) ?? { operationId: params.operationId, kind: 'runner.start', status: 'completed', result: runner };
    if (method === 'settings.setApiKey') return { set: true, last4: 'ab12' };
    throw new Error(`Unexpected ${method}`);
  });
  const req = (path: string, init: RequestInit & { headers?: Record<string, string> } = {}) => server.app.request(path, { ...init, headers: { host: HOST, ...init.headers } });
  return { server, call, req, receipts };
}
async function login(server: ReturnType<typeof setup>['server'], req: ReturnType<typeof setup>['req']) {
  const response = await req('/api/v1/launch', { method: 'POST', headers: { origin: ORIGIN, 'content-type': 'application/json' }, body: JSON.stringify({ nonce: server.sessions.issueNonce() }) });
  return { cookie: response.headers.get('set-cookie')!.split(';')[0], csrf: (await response.json() as { csrfToken: string }).csrfToken };
}
// A real repository with one commit, so the registration reads a branch and a HEAD.
function repository({ commit = true } = {}) {
  const repo = temp();
  const git = (...args: string[]) => execFileSync('git', ['-C', repo, ...args], { env: { ...process.env, GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_NOSYSTEM: '1' }, stdio: 'pipe' });
  git('init'); git('config', 'user.name', 'Test'); git('config', 'user.email', 'test@example.com');
  if (!commit) return { repo, head: '' };
  writeFileSync(join(repo, 'file'), 'fixture'); git('add', '.'); git('commit', '-m', 'init');
  return { repo, head: execFileSync('git', ['-C', repo, 'rev-parse', 'HEAD'], { encoding: 'utf8' }).trim() };
}

describe('local API', () => {
  it('requires a sign-in, the exact Host and the CSRF token on mutations', async () => {
    const { server, req } = setup();
    try {
      expect((await req('/api/v1/state')).status).toBe(401);
      expect((await req('/api/v1/state', { headers: { host: 'evil.example' } })).status).toBe(403);
      expect((await req('/api/v1/launch', { method: 'POST', headers: { origin: ORIGIN, 'content-type': 'application/json' }, body: JSON.stringify({ nonce: 'unknown' }) })).status).toBe(401);
      const { cookie, csrf } = await login(server, req);
      expect((await req('/api/v1/state', { headers: { cookie } })).status).toBe(200);
      expect((await req('/api/v1/settings', { method: 'PATCH', headers: { cookie, origin: ORIGIN, 'content-type': 'application/json' }, body: JSON.stringify({ theme: 'dark' }) })).status).toBe(403);
      const patched = await req('/api/v1/settings', { method: 'PATCH', headers: { cookie, origin: ORIGIN, 'x-csrf-token': csrf, 'content-type': 'application/json' }, body: JSON.stringify({ theme: 'dark' }) });
      expect(await patched.json()).toEqual({ theme: 'dark' });
    } finally { server.close(); }
  });

  it('registers a repository by path, lists it, and removes the record without touching the repository', async () => {
    const { server, req } = setup();
    try {
      const { cookie, csrf } = await login(server, req);
      const { repo, head } = repository();
      const headNow = () => execFileSync('git', ['-C', repo, 'rev-parse', 'HEAD'], { encoding: 'utf8' }).trim();
      const mutate = (method: string, path: string, body?: unknown) => req(path, { method, headers: { cookie, origin: ORIGIN, 'x-csrf-token': csrf, 'content-type': 'application/json' }, body: body === undefined ? undefined : JSON.stringify(body) });
      const added = await mutate('POST', '/api/v1/projects', { path: repo });
      expect(added.status).toBe(201);
      const project = await added.json() as { id: string; baseRevision: string };
      expect(project.baseRevision).toBe(head);
      expect((await mutate('POST', '/api/v1/projects', { path: repo })).status).toBe(201);
      expect(((await (await req('/api/v1/state', { headers: { cookie } })).json()) as { projects: unknown[] }).projects).toHaveLength(1);
      expect((await mutate('DELETE', `/api/v1/projects/${project.id}`)).status).toBe(204);
      expect(headNow()).toBe(head);
      expect(readFileSync(join(repo, 'file'), 'utf8')).toBe('fixture');
      expect((await mutate('DELETE', `/api/v1/projects/${project.id}`)).status).toBe(404);
      expect(((await (await req('/api/v1/state', { headers: { cookie } })).json()) as { projects: unknown[] }).projects).toEqual([]);
    } finally { server.close(); }
  });

  it('refuses a folder that is not a Git repository, and a repository without commits, with plain messages', async () => {
    const { server, req } = setup();
    try {
      const { cookie, csrf } = await login(server, req);
      const add = (path: string) => req('/api/v1/projects', { method: 'POST', headers: { cookie, origin: ORIGIN, 'x-csrf-token': csrf, 'content-type': 'application/json' }, body: JSON.stringify({ path }) });
      const plain = await add(temp());
      expect(plain.status).toBe(400);
      expect(await plain.json()).toEqual({ error: 'That folder is not a Git repository.' });
      const empty = await add(repository({ commit: false }).repo);
      expect(empty.status).toBe(400);
      expect(await empty.json()).toEqual({ error: 'That repository has no commits yet.' });
    } finally { server.close(); }
  });

  it('never shows a bridge error path in the readiness details', async () => {
    const { server, req, call } = setup();
    vi.spyOn(console, 'error').mockImplementation(() => {});
    try {
      const { cookie } = await login(server, req);
      call.mockRejectedValue(new CoreNotSent('spawn /Users/someone/secret/hypertrial ENOENT'));
      const state = await (await req('/api/v1/state', { headers: { cookie } })).text();
      const needs = await (await req('/api/v1/needs', { headers: { cookie } })).text();
      expect(state).toContain('could not connect');
      expect(state).toContain('Runner status is unavailable.');
      expect(state).not.toContain('/Users/someone');
      expect(needs).not.toContain('/Users/someone');
    } finally { server.close(); }
  });

  it('answers only runner.start receipts', async () => {
    const { server, req, call } = setup();
    try {
      const { cookie } = await login(server, req);
      call.mockResolvedValueOnce({ operationId: '11111111-1111-4111-8111-111111111111', kind: 'runner.stop', status: 'completed', result: runner });
      expect((await req('/api/v1/operations/11111111-1111-4111-8111-111111111111', { headers: { cookie } })).status).toBe(404);
    } finally { server.close(); }
  });

  it('maps Hypertrial refusals to statuses; conflict and not_found keep their wording, other refusals get Duke copy', async () => {
    const { server, req, call } = setup();
    vi.spyOn(console, 'error').mockImplementation(() => {});
    try {
      const { cookie, csrf } = await login(server, req);
      const message = 'Hypertrial failed in /Users/someone/secret';
      const cases = [
        ['conflict', 409, message],
        ['not_found', 404, message],
        ['stale', 409, 'This specification changed. Reload it and review it again.'],
        ['invalid_request', 400, 'Duke could not accept that request. Check the entries and try again.'],
        ['unsupported', 400, 'Hypertrial cannot do that yet.'],
        ['internal', 500, 'The local operation failed.'],
      ] as const;
      for (const [code, status, error] of cases) {
        call.mockRejectedValueOnce(new CoreError(message, code));
        const response = await req('/api/v1/runner/start', { method: 'POST', headers: { cookie, origin: ORIGIN, 'x-csrf-token': csrf, 'content-type': 'application/json' }, body: '{}' });
        expect(response.status).toBe(status);
        expect((await response.json() as { error: string }).error).toBe(error);
      }
    } finally { server.close(); }
  });

  it('answers a stale decision refusal from the core with 409 and the reload sentence', async () => {
    const { server, req, call } = setup();
    vi.spyOn(console, 'error').mockImplementation(() => {});
    try {
      const { cookie, csrf } = await login(server, req);
      call.mockRejectedValueOnce(new CoreError('The specification moved to version 3.', 'stale'));
      const response = await req('/api/v1/decisions/commit', { method: 'POST', headers: { cookie, origin: ORIGIN, 'x-csrf-token': csrf, 'content-type': 'application/json' }, body: JSON.stringify({ token: 'token-1', requestId: 'request-1' }) });
      expect(response.status).toBe(409);
      expect((await response.json() as { error: string }).error).toBe('This specification changed. Reload it and review it again.');
    } finally { server.close(); }
  });

  it('refuses a body over 64 KiB, both when Content-Length declares it and when it is absent', async () => {
    const { server, req } = setup();
    try {
      const { cookie, csrf } = await login(server, req);
      const big = 'x'.repeat(70000);
      expect((await req('/api/v1/projects', { method: 'POST', headers: { cookie, origin: ORIGIN, 'x-csrf-token': csrf, 'content-type': 'application/json', 'content-length': String(big.length) }, body: big })).status).toBe(413);
      expect((await req('/api/v1/projects', { method: 'POST', headers: { cookie, origin: ORIGIN, 'x-csrf-token': csrf, 'content-type': 'application/json' }, body: big })).status).toBe(413);
      expect((await req('/api/v1/launch', { method: 'POST', headers: { origin: ORIGIN, 'content-type': 'application/json' }, body: big })).status).toBe(413);
    } finally { server.close(); }
  });

  it('reports the bridge and runner readiness, and names a stopped runner as needing you', async () => {
    const { server, req, call } = setup();
    try {
      const { cookie, csrf } = await login(server, req);
      const state = await (await req('/api/v1/state', { headers: { cookie } })).json() as { readiness: { id: string; status: string }[] };
      expect(state.readiness.map(check => [check.id, check.status])).toEqual([['core', 'ready'], ['runner', 'missing'], ['claude', 'missing'], ['lean-image', 'missing'], ['z3-image', 'missing']]);
      // No project exists here, and the setup items still list: a missing key or image never depends on a project.
      const needs = await (await req('/api/v1/needs', { headers: { cookie } })).json() as { items: { id: string; action: string }[] };
      expect(needs.items).toEqual([expect.objectContaining({ id: 'setup:runner', action: 'Open Settings' }), expect.objectContaining({ id: 'setup:claude', action: 'Open Settings' }), expect.objectContaining({ id: 'setup:lean-image', action: 'Open Settings' }), expect.objectContaining({ id: 'setup:z3-image', action: 'Open Settings' })]);
      const started = await req('/api/v1/runner/start', { method: 'POST', headers: { cookie, origin: ORIGIN, 'x-csrf-token': csrf, 'content-type': 'application/json' }, body: JSON.stringify({ recreate: false }) });
      expect(started.status).toBe(202);
      const { operationId } = await started.json() as { operationId: string };
      expect(call).toHaveBeenCalledWith('runner.start', expect.objectContaining({ operationId, recreate: false }));
      expect((await req(`/api/v1/operations/${operationId}`, { headers: { cookie } })).status).toBe(200);
      expect((await req('/api/v1/operations/not-a-uuid', { headers: { cookie } })).status).toBe(400);
    } finally { server.close(); }
  });

  it('builds the Z3 or Lean image through the runner, refuses any other template, and answers the build receipt', async () => {
    const { server, req, call, receipts } = setup();
    try {
      const { cookie, csrf } = await login(server, req);
      const post = (body: unknown) => req('/api/v1/images', { method: 'POST', headers: { cookie, origin: ORIGIN, 'x-csrf-token': csrf, 'content-type': 'application/json' }, body: JSON.stringify(body) });
      expect((await post({ template: 'python' })).status).toBe(400);
      const started = await post({ template: 'z3' });
      expect(started.status).toBe(202);
      const { operationId } = await started.json() as { operationId: string };
      expect(call).toHaveBeenCalledWith('runner.image.build', { operationId, template: 'z3' });
      receipts.set(operationId, { operationId, kind: 'runner.image.build', status: 'completed', result: builtImage });
      expect(await (await req(`/api/v1/operations/${operationId}`, { headers: { cookie } })).json()).toEqual(expect.objectContaining({ status: 'completed', result: builtImage }));
    } finally { server.close(); }
  });

  it('lists the setup items while the first status read is still pending, rather than listing nothing', async () => {
    const { server, req, call } = setup();
    try {
      const { cookie } = await login(server, req);
      const original = call.getMockImplementation()!;
      call.mockImplementation(async (method: string, params: Record<string, unknown> = {}) => (method === 'system.status' ? new Promise<never>(() => undefined) : original(method, params)));
      const needs = await (await req('/api/v1/needs', { headers: { cookie } })).json() as { items: { id: string }[] };
      expect(needs.items.map(item => item.id)).toEqual(['setup:runner', 'setup:claude', 'setup:lean-image', 'setup:z3-image']);
    } finally { server.close(); }
  });

  it('forwards the API key to Hypertrial without storing it in any record, and leaves out the removed routes', async () => {
    const { server, req, call } = setup();
    try {
      const { cookie, csrf } = await login(server, req);
      const key = `sk-ant-${'A'.repeat(24)}`;
      const saved = await req('/api/v1/settings/api-key', { method: 'PUT', headers: { cookie, origin: ORIGIN, 'x-csrf-token': csrf, 'content-type': 'application/json' }, body: JSON.stringify({ key }) });
      expect(await saved.json()).toEqual({ set: true, last4: 'ab12' });
      expect(call).toHaveBeenCalledWith('settings.setApiKey', { key });
      expect(JSON.stringify(server.service.db.prepare('SELECT * FROM records').all())).not.toContain(key);
      expect((await req('/api/v1/settings/api-key', { method: 'PUT', headers: { cookie, origin: ORIGIN, 'x-csrf-token': csrf, 'content-type': 'application/json' }, body: JSON.stringify({ key: 'short' }) })).status).toBe(400);
      expect((await req('/api/v1/demo', { method: 'POST', headers: { cookie, origin: ORIGIN, 'x-csrf-token': csrf, 'content-type': 'application/json' }, body: '{}' })).status).toBe(404);
      expect((await req('/api/v1/projects/x/image', { method: 'POST', headers: { cookie, origin: ORIGIN, 'x-csrf-token': csrf } })).status).toBe(404);
    } finally { server.close(); }
  });
});
