import { afterEach, describe, expect, it, vi } from 'vitest';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { defaultAuditBudget } from '@hypertrial/contracts';
import { createApp } from '../src/index';
import { CoreError } from '../src/bridge';

const HOST = '127.0.0.1:4310', ORIGIN = `http://${HOST}`;
const pin = { version: '0.1.3.dev0', packageDigest: 'a'.repeat(64) };
const runner = { state: 'running', mounts: 'mounted', versions: {}, detail: 'The runner is running.', next: 'none' };
const stoppedRunner = { state: 'stopped', mounts: 'unshared', versions: {}, detail: 'The runner is stopped.', next: 'start_runner' };
const imageId = `sha256:${'8'.repeat(64)}`;
// A Mac that is ready to run an audit: the runner is running and both proof images are built. Tests that need setup change it.
const readyLean = { version: '4.35.0', imageId, next: 'none' }, readyZ3 = { version: '5.5.0', imageId, next: 'none' };
// The shared bridge fixture supplies realistic result shapes; each test changes only the fields it needs.
const examples = JSON.parse(readFileSync(fileURLToPath(new URL('../../../../tests/fixtures/duke-bridge-v3.json', import.meta.url)), 'utf8')).examples as Record<string, any>;
const auditId = examples.auditGet.id as string;
const revision = 'a'.repeat(40), digest = '1'.repeat(64), otherDigest = 'f'.repeat(64);
const busy = 'Another audit is already running. Wait for it to finish.';
const directories: string[] = [];

afterEach(() => { vi.useRealTimers(); vi.restoreAllMocks(); for (const path of directories.splice(0)) rmSync(path, { recursive: true, force: true }); });
function temp() { const path = mkdtempSync(join(tmpdir(), 'duke-audit-')); directories.push(path); return path; }

type Handler = (params: Record<string, any>) => unknown;

// The bridge answers from the handlers table, which a test changes before it makes its request.
function setup() {
  const reveal = vi.fn(async (_path: string) => {});
  const server = createApp({ dataDir: temp(), origin: ORIGIN, host: HOST, coreBin: '/missing/hypertrial', reveal });
  const handlers: Record<string, Handler> = {
    initialize: () => ({ protocol: 3, instanceId: 'test', core: pin }),
    'system.status': () => ({ core: pin, runner, apiKey: { set: false, last4: null }, claude: { ready: false, detail: 'No Claude sign-in or API key: run ant auth login, or add an API key in Settings', models: [] }, lean: readyLean, z3: readyZ3 }),
    'audit.list': () => ({ audits: [] }),
    'audit.get': () => examples.auditGet,
  };
  const call = vi.spyOn(server.service.bridge, 'call').mockImplementation(async (method: string, params: Record<string, any> = {}) => {
    const handler = handlers[method];
    if (!handler) throw new Error(`Unexpected ${method}`);
    return handler(params);
  });
  const req = (path: string, init: RequestInit & { headers?: Record<string, string> } = {}) => server.app.request(path, { ...init, headers: { host: HOST, ...init.headers } });
  return { server, call, handlers, req, reveal };
}

// A signed-in session: send adds the cookie, the same-origin header and the CSRF token to a mutation.
async function signIn() {
  const { server, call, handlers, req, reveal } = setup();
  const launch = await req('/api/v1/launch', { method: 'POST', headers: { origin: ORIGIN, 'content-type': 'application/json' }, body: JSON.stringify({ nonce: server.sessions.issueNonce() }) });
  const cookie = launch.headers.get('set-cookie')!.split(';')[0];
  const csrf = (await launch.json() as { csrfToken: string }).csrfToken;
  const send = (method: string, path: string, body?: unknown, headers: Record<string, string> = {}) => req(path, { method, headers: { cookie, origin: ORIGIN, 'x-csrf-token': csrf, 'content-type': 'application/json', ...headers }, body: body === undefined ? undefined : JSON.stringify(body) });
  const get = (path: string) => req(path, { headers: { cookie } });
  return { server, call, handlers, send, get, cookie, csrf, reveal };
}
type Session = Awaited<ReturnType<typeof signIn>>;

// A real repository with one commit, registered as a project; its path is the one the bridge receives.
async function registerProject(s: Session) {
  const repo = temp();
  const git = (...args: string[]) => execFileSync('git', ['-C', repo, ...args], { env: { ...process.env, GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_NOSYSTEM: '1' }, stdio: 'pipe' });
  git('init'); git('config', 'user.name', 'Test'); git('config', 'user.email', 'test@example.com');
  writeFileSync(join(repo, 'file'), 'fixture'); git('add', '.'); git('commit', '-m', 'init');
  const response = await s.send('POST', '/api/v1/projects', { path: repo });
  return await response.json() as { id: string; path: string };
}

// Lets a due poll run and the calls it awaits settle, then moves the fake clock forward.
async function tick(ms: number) {
  await vi.advanceTimersByTimeAsync(ms);
  for (let i = 0; i < 50; i++) await Promise.resolve();
}

const auditSummary = (overrides: Record<string, unknown> = {}) => ({ ...examples.auditCreated, ...overrides });

describe('audit routes', () => {
  it('validates workspace reads and persists markers by exact audit and digest', async () => {
    const s = await signIn();
    try {
      const project = await registerProject(s);
      s.handlers['audit.get'] = () => ({ ...examples.auditGet, repo: project.path });
      s.handlers['cas.get'] = params => ({ ...examples.casView, digest: params.digest });
      const url = `/api/v1/audits/${auditId}/review-progress?kind=cas&digest=${digest}`;
      expect(await (await s.get(url)).json()).toEqual({ reviewed: [], selected: null });
      expect(await (await s.send('PATCH', url, { item: 'claim-1', reviewed: true, selected: 'claim-1' })).json()).toEqual({ reviewed: ['claim-1'], selected: 'claim-1' });
      expect(await (await s.send('PATCH', url, { selected: null })).json()).toEqual({ reviewed: ['claim-1'], selected: null });
      expect(await (await s.get(url.replace(digest, otherDigest))).json()).toEqual({ reviewed: [], selected: null });
      expect((await s.send('PATCH', url, { item: 'claim-1' })).status).toBe(400);
      expect((await s.get(`/api/v1/audits/${auditId}/source?digest=${digest}&path=a&first=1&last=201`)).status).toBe(400);
      s.handlers['audit.get'] = () => ({ ...examples.auditGet, repo: '/unregistered' });
      expect((await s.get(url)).status).toBe(404);
      s.handlers['audit.get'] = () => ({ ...examples.auditGet, repo: project.path });
      s.handlers['audit.delete'] = () => null;
      expect((await s.send('DELETE', `/api/v1/audits/${auditId}`)).status).toBe(204);
      expect(await (await s.get(url)).json()).toEqual({ reviewed: [], selected: null });
    } finally { await s.server.close(); }
  });

  it('shows an idle edited CAS as drafting, not interrupted', async () => {
    const s = await signIn();
    try {
      s.handlers['audit.get'] = () => ({ ...examples.auditGet, status: 'drafting_cas', needsRecheck: true });
      expect(await (await s.get(`/api/v1/audits/${auditId}`)).json()).toMatchObject({ status: 'drafting_cas', needsRecheck: true });
    } finally { await s.server.close(); }
  });

  it('refuses a mutation without the CSRF token or the session', async () => {
    const s = await signIn();
    const project = await registerProject(s);
    const body = { revision, scope: { paths: [], note: '' }, model: 'claude-haiku-5-5' };
    expect((await s.send('POST', `/api/v1/projects/${project.id}/audits`, body, { 'x-csrf-token': 'wrong' })).status).toBe(403);
    expect((await s.server.app.request(`/api/v1/projects/${project.id}/audits`, { method: 'POST', headers: { host: HOST, origin: ORIGIN, 'content-type': 'application/json' }, body: JSON.stringify(body) })).status).toBe(401);
    expect(s.call).not.toHaveBeenCalledWith('audit.create', expect.anything());
    s.server.close();
  });

  it('gives the refs of the project repository', async () => {
    const s = await signIn();
    try {
      const project = await registerProject(s);
      s.handlers['repo.refs'] = () => examples.repoRefs;
      const response = await s.get(`/api/v1/projects/${project.id}/refs`);
      expect(response.status).toBe(200);
      expect(await response.json()).toEqual(examples.repoRefs);
      expect(s.call).toHaveBeenCalledWith('repo.refs', { repo: project.path });
      expect((await s.get('/api/v1/projects/missing/refs')).status).toBe(404);
    } finally { s.server.close(); }
  });

  it('lists only the audits whose repository is the project\'s', async () => {
    const s = await signIn();
    try {
      const project = await registerProject(s);
      s.handlers['audit.list'] = () => ({ audits: [auditSummary({ repo: project.path }), auditSummary({ id: 'audit-elsewhere', repo: '/work/other' })] });
      const response = await s.get(`/api/v1/projects/${project.id}/audits`);
      expect((await response.json() as { audits: { id: string }[] }).audits.map(audit => audit.id)).toEqual([auditId]);
    } finally { s.server.close(); }
  });

  it('creates an audit with the default budget when none is given, and fills only the omitted budget fields', async () => {
    const s = await signIn();
    try {
      const project = await registerProject(s);
      expect(defaultAuditBudget).toEqual({ dollars: 10, wallClockSeconds: 7200, sclRounds: 20, ivlRounds: 60 });
      s.handlers['audit.create'] = () => auditSummary({ repo: project.path });
      const created = await s.send('POST', `/api/v1/projects/${project.id}/audits`, { revision, scope: { paths: ['src'], note: 'queue' }, model: 'claude-haiku-5-5' });
      expect(created.status).toBe(201);
      expect(s.call).toHaveBeenLastCalledWith('audit.create', { repo: project.path, revision, scope: { paths: ['src'], note: 'queue' }, model: 'claude-haiku-5-5', budget: defaultAuditBudget });
      s.handlers['audit.get'] = params => ({ ...examples.auditGet, id: params.auditId, repo: project.path });
      await s.send('POST', `/api/v1/projects/${project.id}/audits`, { revision, scope: { paths: [], note: '' }, model: 'claude-haiku-5-5', budget: { dollars: 5 }, priorAuditId: 'audit-0a1b2c3d4e5f6070' });
      expect(s.call).toHaveBeenLastCalledWith('audit.create', expect.objectContaining({ budget: { ...defaultAuditBudget, dollars: 5 }, priorAuditId: 'audit-0a1b2c3d4e5f6070' }));
    } finally { s.server.close(); }
  });

  it('refuses a malformed audit request and names the field, without calling Hypertrial', async () => {
    const s = await signIn();
    vi.spyOn(console, 'error').mockImplementation(() => {});
    try {
      const project = await registerProject(s);
      const valid = { revision, scope: { paths: [], note: '' }, model: 'claude-haiku-5-5' };
      const refusals: [string, unknown, string][] = [
        ['revision', { ...valid, revision: 'main' }, 'revision'],
        ['an unknown field', { ...valid, extra: true }, 'extra'],
        ['a missing scope', { revision, model: valid.model }, 'scope'],
        ['a zero dollar budget', { ...valid, budget: { dollars: 0 } }, 'budget.dollars'],
        ['a fractional round cap', { ...valid, budget: { sclRounds: 1.5 } }, 'budget.sclRounds'],
        ['a malformed prior audit', { ...valid, priorAuditId: '../escape' }, 'priorAuditId'],
      ];
      for (const [, body, field] of refusals) {
        const response = await s.send('POST', `/api/v1/projects/${project.id}/audits`, body);
        expect(response.status).toBe(400);
        expect((await response.json() as { error: string }).error).toContain(field);
      }
      expect(s.call).not.toHaveBeenCalledWith('audit.create', expect.anything());
    } finally { s.server.close(); }
  });

  it('answers a Hypertrial refusal on create with its status and Duke copy, not the engine text', async () => {
    const s = await signIn();
    try {
      const project = await registerProject(s);
      s.handlers['audit.create'] = () => { throw new CoreError('Revision is not in this repository', 'invalid_request'); };
      const response = await s.send('POST', `/api/v1/projects/${project.id}/audits`, { revision, scope: { paths: [], note: '' }, model: 'claude-haiku-5-5' });
      expect(response.status).toBe(400);
      expect(await response.json()).toEqual({ error: 'Duke could not accept that request. Check the entries and try again.' });
    } finally { s.server.close(); }
  });

  it('reads an audit, refuses a malformed audit ID, and maps a missing audit to 404', async () => {
    const s = await signIn();
    try {
      const response = await s.get(`/api/v1/audits/${auditId}`);
      expect(response.status).toBe(200);
      expect(await response.json()).toEqual(examples.auditGet);
      expect((await s.get('/api/v1/audits/bad%20id')).status).toBe(400);
      s.handlers['audit.get'] = () => { throw new CoreError('Unknown audit', 'not_found'); };
      expect((await s.get(`/api/v1/audits/${auditId}`)).status).toBe(404);
    } finally { s.server.close(); }
  });

  it('starts one run with an operation ID, refuses a second while it is live, and allows a run again once it ends', async () => {
    const s = await signIn();
    vi.spyOn(console, 'error').mockImplementation(() => {});
    try {
      vi.useFakeTimers();
      const receipts = ['running', 'running', 'completed'];
      s.handlers['audit.run'] = params => ({ operationId: params.operationId });
      s.handlers['operation.get'] = params => ({ operationId: params.operationId, kind: 'audit.run', status: receipts.shift() ?? 'completed' });
      const started = await s.send('POST', `/api/v1/audits/${auditId}/run`);
      expect(started.status).toBe(202);
      const { operationId } = await started.json() as { operationId: string };
      expect(operationId).toMatch(/^[0-9a-f-]{36}$/);
      await tick(0);
      expect(s.call).toHaveBeenCalledWith('audit.run', { operationId, auditId });
      const second = await s.send('POST', '/api/v1/audits/audit-second/run');
      expect(second.status).toBe(409);
      expect(await second.json()).toEqual({ error: busy });
      await tick(0); await tick(2000); await tick(2000);
      expect((await s.send('POST', `/api/v1/audits/${auditId}/run`)).status).toBe(202);
    } finally { s.server.close(); }
  });

  it('attaches to the run Hypertrial names when it refuses a second one, stays busy until that run ends, then allows a run again', async () => {
    const s = await signIn();
    vi.spyOn(console, 'error').mockImplementation(() => {});
    try {
      vi.useFakeTimers();
      s.handlers['audit.run'] = () => { throw new CoreError('Audit run run-1 is in progress; attach to it with operation.get', 'conflict', 'run-1', auditId); };
      expect((await s.send('POST', `/api/v1/audits/${auditId}/run`)).status).toBe(202);
      let receipt = 'running';
      s.handlers['operation.get'] = params => ({ operationId: params.operationId, kind: 'audit.run', status: receipt });
      await tick(0);
      // The refused run is not shown as running; the run Hypertrial names is, and a second request is refused while it lasts.
      expect((await s.send('POST', `/api/v1/audits/${auditId}/run`)).status).toBe(409);
      expect(await (await s.send('POST', `/api/v1/audits/${auditId}/run`)).json()).toEqual({ error: busy });
      receipt = 'completed';
      await tick(2000);
      s.handlers['audit.run'] = params => ({ operationId: params.operationId });
      expect((await s.send('POST', `/api/v1/audits/${auditId}/run`)).status).toBe(202);
    } finally { s.server.close(); }
  });

  it('keeps the run reserved when the reply to a run is lost, and releases it once Hypertrial does not know the operation', async () => {
    const s = await signIn();
    vi.spyOn(console, 'error').mockImplementation(() => {});
    try {
      vi.useFakeTimers();
      s.handlers['audit.run'] = () => { throw new Error('Hypertrial audit.run timed out; do not replay an uncertain decision.'); };
      expect((await s.send('POST', `/api/v1/audits/${auditId}/run`)).status).toBe(202);
      await tick(0);
      expect((await s.send('POST', `/api/v1/audits/${auditId}/run`)).status).toBe(409);
      s.handlers['operation.get'] = () => { throw new CoreError('No operation has that ID.', 'not_found'); };
      await tick(2000);
      s.handlers['audit.run'] = params => ({ operationId: params.operationId });
      expect((await s.send('POST', `/api/v1/audits/${auditId}/run`)).status).toBe(202);
    } finally { s.server.close(); }
  });

  it('gives up following a run after repeated read failures, releases it, and publishes an audit event so the page refetches', async () => {
    const s = await signIn();
    vi.spyOn(console, 'error').mockImplementation(() => {});
    try {
      vi.useFakeTimers();
      s.handlers['audit.run'] = params => ({ operationId: params.operationId });
      s.handlers['operation.get'] = () => { throw new Error('Hypertrial is restarting'); };
      const events: unknown[] = [];
      s.server.service.subscribeAudit(event => events.push(event));
      expect((await s.send('POST', `/api/v1/audits/${auditId}/run`)).status).toBe(202);
      for (let i = 0; i < 60 && events.length === 0; i++) await tick(30000);
      expect(events).toEqual([{ auditId, status: examples.auditGet.status }]);
      expect((await s.send('POST', `/api/v1/audits/${auditId}/run`)).status).toBe(202);
    } finally { s.server.close(); }
  });

  it('publishes a run from running to awaiting CAS approval, then its end, and keeps the status of each poll', async () => {
    const s = await signIn();
    try {
      vi.useFakeTimers();
      const events: unknown[] = [];
      s.server.service.subscribeAudit(event => events.push(event));
      const receipts = ['running', 'running', 'completed'];
      const states = ['drafting_cas', 'awaiting_cas_approval', 'awaiting_cas_approval'];
      s.handlers['audit.run'] = params => ({ operationId: params.operationId });
      s.handlers['operation.get'] = params => ({ operationId: params.operationId, kind: 'audit.run', status: receipts.shift() });
      s.handlers['audit.get'] = () => ({ ...examples.auditGet, status: states.shift(), holdReason: null });
      expect((await s.send('POST', `/api/v1/audits/${auditId}/run`)).status).toBe(202);
      await tick(0);
      expect(events).toEqual([{ auditId, status: 'drafting_cas' }]);
      await tick(2000);
      expect(events.at(-1)).toEqual({ auditId, status: 'awaiting_cas_approval' });
      await tick(2000);
      expect(events).toEqual([{ auditId, status: 'drafting_cas' }, { auditId, status: 'awaiting_cas_approval' }, { auditId, status: 'awaiting_cas_approval' }]);
      await tick(10000);
      expect(events).toHaveLength(3);
      expect(s.call.mock.calls.filter(([method]) => method === 'operation.get')).toHaveLength(3);
    } finally { s.server.close(); }
  });

  it('streams audit events on the revision stream as a named event', async () => {
    const s = await signIn();
    try {
      vi.useFakeTimers();
      const stream = await s.get('/api/v1/events');
      const reader = stream.body!.getReader();
      const decoder = new TextDecoder();
      let text = '';
      s.handlers['audit.run'] = params => ({ operationId: params.operationId });
      s.handlers['operation.get'] = params => ({ operationId: params.operationId, kind: 'audit.run', status: 'completed' });
      s.handlers['audit.get'] = () => ({ ...examples.auditGet, status: 'awaiting_cas_approval', holdReason: null });
      expect((await s.send('POST', `/api/v1/audits/${auditId}/run`)).status).toBe(202);
      await tick(0); await tick(200);
      const frame = `event: audit\ndata: ${JSON.stringify({ auditId, status: 'awaiting_cas_approval' })}\n\n`;
      for (let reads = 0; !text.includes(frame) && reads < 50; reads++) text += decoder.decode((await reader.read()).value);
      expect(text).toContain(frame);
      await reader.cancel();
    } finally { s.server.close(); }
  });

  it('validates each audit request before it reaches Hypertrial', async () => {
    const s = await signIn();
    try {
      s.handlers['audit.cancel'] = () => ({ ...auditSummary(), cancelRequested: true });
      expect((await s.send('POST', `/api/v1/audits/${auditId}/cancel`)).status).toBe(200);
      expect(s.call).toHaveBeenLastCalledWith('audit.cancel', { auditId });
      s.handlers['audit.setBudget'] = () => auditSummary({ spentDollars: 0.42 });
      const budget = { dollars: 5, wallClockSeconds: 3600, sclRounds: 3, ivlRounds: 5 };
      expect((await s.send('PUT', `/api/v1/audits/${auditId}/budget`, budget)).status).toBe(200);
      expect(s.call).toHaveBeenLastCalledWith('audit.setBudget', { auditId, budget });
      expect((await s.send('PUT', `/api/v1/audits/${auditId}/budget`, { dollars: 5 })).status).toBe(400);
      expect((await s.send('PUT', `/api/v1/audits/${auditId}/budget`, { ...budget, dollars: -1 })).status).toBe(400);
      s.handlers['inventory.get'] = () => examples.inventory;
      expect((await s.get(`/api/v1/audits/${auditId}/inventory?offset=2&limit=5`)).status).toBe(200);
      expect(s.call).toHaveBeenLastCalledWith('inventory.get', { auditId, offset: 2, limit: 5 });
      expect(await (await s.get(`/api/v1/audits/${auditId}/inventory`)).json()).toEqual(examples.inventory);
      expect(s.call).toHaveBeenLastCalledWith('inventory.get', { auditId, offset: 0, limit: 100 });
      for (const query of ['limit=0', 'limit=1001', 'offset=-1', 'limit=abc', 'extra=1']) expect((await s.get(`/api/v1/audits/${auditId}/inventory?${query}`)).status).toBe(400);
      s.handlers['record.get'] = () => examples.recordRaw;
      expect(await (await s.get(`/api/v1/audits/${auditId}/records/${digest}`)).json()).toEqual(examples.recordRaw);
      expect(s.call).toHaveBeenLastCalledWith('record.get', { auditId, digest });
      expect((await s.get(`/api/v1/audits/${auditId}/records/ABC`)).status).toBe(400);
    } finally { s.server.close(); }
  });

  it('reads the CAS, and edits it only against a base digest and a list of edits', async () => {
    const s = await signIn();
    try {
      s.handlers['cas.get'] = () => examples.casView;
      s.handlers['cas.edit'] = () => examples.casEdited;
      expect(await (await s.get(`/api/v1/audits/${auditId}/cas`)).json()).toEqual(examples.casView);
      expect(s.call).toHaveBeenLastCalledWith('cas.get', { auditId });
      expect((await s.get(`/api/v1/audits/${auditId}/cas?digest=${digest}`)).status).toBe(200);
      expect(s.call).toHaveBeenLastCalledWith('cas.get', { auditId, digest });
      expect((await s.get(`/api/v1/audits/${auditId}/cas?digest=nope`)).status).toBe(400);
      const edit = { op: 'update_claim', claim: { id: 'c1', parent: null, text: 'Queue entries are ordered by arrival.', kind: 'observation', sources: [], examples: [], dependsOn: [], assumptions: [] } };
      const edited = await s.send('POST', `/api/v1/audits/${auditId}/cas/edits`, { baseDigest: digest, edits: [edit] });
      expect(edited.status).toBe(200);
      expect(await edited.json()).toEqual(examples.casEdited);
      expect(s.call).toHaveBeenLastCalledWith('cas.edit', { auditId, baseDigest: digest, edits: [edit] });
      expect((await s.send('POST', `/api/v1/audits/${auditId}/cas/edits`, { baseDigest: digest, edits: [] })).status).toBe(400);
      expect((await s.send('POST', `/api/v1/audits/${auditId}/cas/edits`, { baseDigest: 'short', edits: [edit] })).status).toBe(400);
    } finally { s.server.close(); }
  });

  it('prepares only the CAS approval and report review decisions, and commits a prepared token in the body', async () => {
    const s = await signIn();
    vi.spyOn(console, 'error').mockImplementation(() => {});
    try {
      s.handlers['decision.prepare'] = () => examples.decisionPrepared;
      s.handlers['decision.commit'] = () => examples.decisionCommitted;
      const prepared = await s.send('POST', `/api/v1/audits/${auditId}/decisions`, { kind: 'cas.approval', digest });
      expect(prepared.status).toBe(200);
      expect(await prepared.json()).toEqual(examples.decisionPrepared);
      expect(s.call).toHaveBeenLastCalledWith('decision.prepare', { auditId, kind: 'cas.approval', digest });
      expect((await s.send('POST', `/api/v1/audits/${auditId}/decisions`, { kind: 'cas.reject', digest })).status).toBe(400);
      expect((await s.send('POST', `/api/v1/audits/${auditId}/decisions`, { kind: 'cas.approval', digest: otherDigest, extra: 1 })).status).toBe(400);
      const token = examples.decisionPrepared.token as string;
      const committed = await s.send('POST', '/api/v1/decisions/commit', { token, requestId: 'approve-1' });
      expect(committed.status).toBe(200);
      expect(s.call).toHaveBeenLastCalledWith('decision.commit', { token, requestId: 'approve-1' });
      expect((await s.send('POST', '/api/v1/decisions/commit', { token: 't'.repeat(257), requestId: 'approve-1' })).status).toBe(400);
      // An unexpected failure is logged; the log never carries the commit token.
      s.handlers['decision.commit'] = () => { throw new Error('boom'); };
      expect((await s.send('POST', '/api/v1/decisions/commit', { token, requestId: 'approve-2' })).status).toBe(500);
      expect(JSON.stringify(vi.mocked(console.error).mock.calls)).not.toContain(token);
    } finally { s.server.close(); }
  });

  it('still lists the setup items when reading the audits fails', async () => {
    const s = await signIn();
    vi.spyOn(console, 'error').mockImplementation(() => {});
    try {
      await registerProject(s);
      s.handlers['audit.list'] = () => { throw new Error('Hypertrial could not list audits'); };
      const response = await s.get('/api/v1/needs');
      expect(response.status).toBe(200);
      const needs = await response.json() as { items: { kind: string }[] };
      expect(needs.items.some(item => item.kind === 'setup')).toBe(true);
    } finally { s.server.close(); }
  });

  it('lists what needs you for each audit awaiting a person, and reads audits only while the bridge is connected', async () => {
    const s = await signIn();
    vi.spyOn(console, 'error').mockImplementation(() => {});
    try {
      const project = await registerProject(s);
      s.handlers['audit.list'] = () => ({ audits: [auditSummary({ repo: project.path, status: 'awaiting_cas_approval' }), auditSummary({ id: 'audit-elsewhere', repo: '/work/other', status: 'held', holdReason: 'Elsewhere' })] });
      const needs = await (await s.get('/api/v1/needs')).json() as { items: { kind: string; href: string }[] };
      expect(needs.items.filter(item => item.kind !== 'setup')).toEqual([expect.objectContaining({ kind: 'approve-cas', action: 'Review Specification', href: `/projects/${project.id}/audits/${auditId}` })]);
      s.handlers.initialize = () => { throw new Error('spawn failed'); };
      s.call.mockClear();
      const disconnected = await (await s.get('/api/v1/needs')).json() as { items: { id: string; kind: string }[] };
      expect(disconnected.items).toContainEqual(expect.objectContaining({ id: 'setup:mac', kind: 'setup', title: 'This Mac Is Not Ready' }));
      expect(disconnected.items.map(item => item.kind)).not.toContain('approve-cas');
      expect(s.call).not.toHaveBeenCalledWith('audit.list', expect.anything());
    } finally { s.server.close(); }
  });

  it('gives the top two levels of the project repository at a revision, for the scope picker', async () => {
    const s = await signIn();
    try {
      const project = await registerProject(s);
      s.handlers['repo.tree'] = () => examples.repoTree;
      const response = await s.get(`/api/v1/projects/${project.id}/tree?revision=${revision}`);
      expect(response.status).toBe(200);
      expect(await response.json()).toEqual(examples.repoTree);
      expect(s.call).toHaveBeenCalledWith('repo.tree', { repo: project.path, revision });
      expect((await s.get(`/api/v1/projects/${project.id}/tree`)).status).toBe(400);
    } finally { s.server.close(); }
  });

  it('passes a re-audit its prior audit, so the new audit starts from the last approved specification', async () => {
    const s = await signIn();
    try {
      const project = await registerProject(s);
      s.handlers['audit.get'] = params => ({ ...examples.auditGet, id: params.auditId, repo: project.path });
      s.handlers['audit.create'] = params => ({ ...examples.auditCreated, prior: params.priorAuditId });
      const created = await s.send('POST', `/api/v1/projects/${project.id}/audits`, { revision, scope: { paths: [], note: '' }, model: 'claude-haiku-5-5', priorAuditId: 'audit-1a2b3c4d5e6f7081' });
      expect(created.status).toBe(201);
      expect(s.call).toHaveBeenCalledWith('audit.create', expect.objectContaining({ priorAuditId: 'audit-1a2b3c4d5e6f7081' }));
    } finally { s.server.close(); }
  });

  it('refuses to seed a re-audit from another registered project before creation', async () => {
    const s = await signIn();
    try {
      const project = await registerProject(s);
      const other = await registerProject(s);
      s.handlers['audit.get'] = () => ({ ...examples.auditGet, repo: other.path });
      const response = await s.send('POST', `/api/v1/projects/${project.id}/audits`, {
        revision, scope: { paths: [], note: '' }, model: 'claude-haiku-5-5', priorAuditId: auditId,
      });
      expect(response.status).toBe(400);
      expect(s.call).not.toHaveBeenCalledWith('audit.create', expect.anything());
    } finally { await s.server.close(); }
  });

  it('sends a chat message to the audit, reads its history, and refuses a message over 4000 characters without asking Hypertrial', async () => {
    const s = await signIn();
    try {
      s.handlers['chat.send'] = params => ({ ...examples.chatSent, echoed: params.message });
      s.handlers['chat.history'] = () => examples.chatHistory;
      const sent = await s.send('POST', `/api/v1/audits/${auditId}/chat`, { message: 'Is the report clean?' });
      expect(sent.status).toBe(200);
      expect(s.call).toHaveBeenCalledWith('chat.send', { auditId, message: 'Is the report clean?' });
      expect(await (await s.get(`/api/v1/audits/${auditId}/chat`)).json()).toEqual(examples.chatHistory);
      s.call.mockClear();
      expect((await s.send('POST', `/api/v1/audits/${auditId}/chat`, { message: 'x'.repeat(4001) })).status).toBe(400);
      expect(s.call).not.toHaveBeenCalledWith('chat.send', expect.anything());
    } finally { s.server.close(); }
  });

  it('a replay stores a record, so it emits a change like the other writes', async () => {
    const s = await signIn();
    try {
      const project = await registerProject(s);
      s.handlers['audit.get'] = () => ({ ...examples.auditGet, repo: project.path });
      s.handlers['report.replay'] = () => ({ recorded: examples.reportEvidence.run, check: examples.reportEvidence.check, replayed: null, differences: [], missing: 'The replay did not finish in 0.05 seconds' });
      const revisions: number[] = [];
      const stop = s.server.service.subscribe(revision => revisions.push(revision));
      try {
        await s.send('POST', `/api/v1/audits/${auditId}/replay`, { digest, run: otherDigest });
        await vi.waitFor(() => expect(revisions.length).toBeGreaterThan(1));
      } finally { stop(); }
    } finally { s.server.close(); }
  });

  it('replays a linked run as a same-origin mutation with its CSRF token, validates its body, and passes Hypertrial refusals through', async () => {
    const s = await signIn();
    try {
      const project = await registerProject(s);
      s.handlers['audit.get'] = () => ({ ...examples.auditGet, repo: project.path });
      const replayed = { recorded: examples.reportEvidence.run, check: examples.reportEvidence.check, replayed: null, differences: [], missing: 'The replay did not finish in 0.05 seconds' };
      s.handlers['report.replay'] = () => replayed;
      const response = await s.send('POST', `/api/v1/audits/${auditId}/replay`, { digest, run: otherDigest });
      expect(response.status).toBe(200);
      expect(s.call).toHaveBeenCalledWith('report.replay', { auditId, digest, run: otherDigest });
      expect(await response.json()).toEqual(replayed);
      s.call.mockClear();
      expect((await s.send('POST', `/api/v1/audits/${auditId}/replay`, { digest, run: 'not-a-digest' })).status).toBe(400);
      expect((await s.send('POST', `/api/v1/audits/${auditId}/replay`, { digest, run: otherDigest }, { 'x-csrf-token': 'wrong' })).status).toBe(403);
      expect(s.call).not.toHaveBeenCalledWith('report.replay', expect.anything());
      s.handlers['report.replay'] = () => { throw new CoreError('Another audit is already running. Wait for it to finish.', 'conflict', 'run-1', auditId); };
      const refused = await s.send('POST', `/api/v1/audits/${auditId}/replay`, { digest, run: otherDigest });
      expect(refused.status).toBe(409);
      expect(await refused.json()).toEqual({ error: busy });
    } finally { await s.server.close(); }
  });

  it('answers a chat refused by Hypertrial as a conflict, with its plain reason', async () => {
    const s = await signIn();
    vi.spyOn(console, 'error').mockImplementation(() => {});
    try {
      s.handlers['chat.send'] = () => { throw new CoreError("The audit's dollar budget is used up; raise the budget to ask a question", 'conflict'); };
      const refused = await s.send('POST', `/api/v1/audits/${auditId}/chat`, { message: 'Hello?' });
      expect(refused.status).toBe(409);
      expect(await refused.json()).toEqual({ error: "The audit's dollar budget is used up; raise the budget to ask a question" });
    } finally { s.server.close(); }
  });

  it('numbers each project\'s audits in creation order, keeps the numbers when one is deleted, and reads a run with no live run as interrupted', async () => {
    const s = await signIn();
    try {
      const project = await registerProject(s);
      const listing = [
        auditSummary({ id: 'audit-b', repo: project.path, created: '2026-12-11T12:02:00+00:00', status: 'awaiting_cas_approval' }),
        auditSummary({ id: 'audit-a', repo: project.path, created: '2026-12-11T12:01:00+00:00', status: 'drafting_cas' }),
        auditSummary({ id: 'audit-c', repo: project.path, created: '2026-12-11T12:03:00+00:00' }),
      ];
      s.handlers['audit.list'] = () => ({ audits: listing });
      const first = await (await s.get('/api/v1/audits')).json() as { audits: { id: string; number: number; projectId: string; status: string; holdAction: string }[] };
      expect(first.audits.map(audit => [audit.id, audit.number, audit.projectId])).toEqual([['audit-a', 1, project.id], ['audit-b', 2, project.id], ['audit-c', 3, project.id]]);
      expect(first.audits[0]).toMatchObject({ status: 'interrupted', holdAction: 'resume' });

      // The highest-numbered audit goes; the next audit takes the next number, not the freed one.
      s.handlers['audit.delete'] = () => null;
      expect((await s.send('DELETE', '/api/v1/audits/audit-c')).status).toBe(204);
      expect(s.call).toHaveBeenCalledWith('audit.delete', { auditId: 'audit-c' });
      listing.splice(0, listing.length, ...listing.filter(audit => audit.id !== 'audit-c'), auditSummary({ id: 'audit-d', repo: project.path, created: '2026-12-11T12:04:00+00:00' }));
      const after = await (await s.get(`/api/v1/projects/${project.id}/audits`)).json() as { audits: { id: string; number: number }[] };
      expect(after.audits.map(audit => [audit.id, audit.number])).toEqual([['audit-a', 1], ['audit-b', 2], ['audit-d', 4]]);
    } finally { s.server.close(); }
  });

  it('never reuses an audit number after its project is removed and added again', async () => {
    const s = await signIn();
    try {
      const project = await registerProject(s);
      s.handlers['audit.list'] = () => ({ audits: [auditSummary({ id: 'audit-x', repo: project.path, created: '2026-12-11T12:01:00+00:00' })] });
      expect(((await (await s.get('/api/v1/audits')).json()) as { audits: { number: number }[] }).audits[0].number).toBe(1);
      expect((await s.send('DELETE', `/api/v1/projects/${project.id}`)).status).toBe(204);
      const readded = await (await s.send('POST', '/api/v1/projects', { path: project.path })).json() as { id: string };
      s.handlers['audit.list'] = () => ({ audits: [
        auditSummary({ id: 'audit-x', repo: project.path, created: '2026-12-11T12:01:00+00:00' }),
        auditSummary({ id: 'audit-y', repo: project.path, created: '2026-12-11T12:02:00+00:00' }),
      ] });
      const listed = await (await s.get('/api/v1/audits')).json() as { audits: { id: string; projectId: string; number: number }[] };
      expect(listed.audits.map(audit => [audit.id, audit.projectId, audit.number])).toEqual([['audit-x', readded.id, 1], ['audit-y', readded.id, 2]]);
    } finally { s.server.close(); }
  });

  it('keeps the audit that holds a conflicted run shown as running, and does not mark the refused audit as running', async () => {
    const s = await signIn();
    vi.useFakeTimers();
    try {
      const project = await registerProject(s);
      s.handlers['audit.list'] = () => ({ audits: [
        auditSummary({ id: 'audit-holder', repo: project.path, status: 'drafting_cas', created: '2026-12-11T12:01:00+00:00' }),
        auditSummary({ id: 'audit-refused', repo: project.path, status: 'drafting_cas', created: '2026-12-11T12:02:00+00:00' }),
      ] });
      s.handlers['audit.run'] = () => { throw new CoreError('Audit run run-0 is in progress', 'conflict', 'run-0', 'audit-holder'); };
      expect((await s.send('POST', '/api/v1/audits/audit-refused/run')).status).toBe(202);
      await tick(0);
      const listed = await (await s.get('/api/v1/audits')).json() as { audits: { id: string; status: string }[] };
      expect(listed.audits.map(audit => [audit.id, audit.status])).toEqual([['audit-holder', 'drafting_cas'], ['audit-refused', 'interrupted']]);
    } finally { s.server.close(); }
  });

  it('brings a dismissed decision back once the audit is edited into a new one', async () => {
    const s = await signIn();
    try {
      const project = await registerProject(s);
      let status = 'awaiting_cas_approval';
      s.handlers['audit.list'] = () => ({ audits: [auditSummary({ repo: project.path, status })] });
      s.handlers['audit.get'] = () => ({ ...examples.auditGet, status, holdReason: null, holdAction: 'none' });
      s.handlers['cas.edit'] = () => { status = 'drafting_cas'; return examples.casView; };
      const needId = `approve-cas:${auditId}`;
      const approvals = async () => ((await (await s.get('/api/v1/needs')).json()) as { items: { id: string }[] }).items.map(item => item.id).filter(id => id === needId);
      expect(await approvals()).toEqual([needId]);

      expect((await s.send('POST', `/api/v1/needs/${encodeURIComponent(needId)}/dismissal`)).status).toBe(204);
      expect(await approvals()).toEqual([]);

      // The edit leaves the audit drafting, and the next draft comes back to awaiting approval: the same status, a new decision.
      expect((await s.send('POST', `/api/v1/audits/${auditId}/cas/edits`, { baseDigest: digest, edits: [{ op: 'set' }] })).status).toBe(200);
      status = 'awaiting_cas_approval';
      expect(await approvals()).toEqual([needId]);
    } finally { s.server.close(); }
  });

  it('refuses to delete an audit Hypertrial refuses, with its plain reason', async () => {
    const s = await signIn();
    vi.spyOn(console, 'error').mockImplementation(() => {});
    try {
      s.handlers['audit.delete'] = () => { throw new CoreError('A published audit cannot be deleted', 'conflict'); };
      const refused = await s.send('DELETE', `/api/v1/audits/${auditId}`);
      expect(refused.status).toBe(409);
      expect(await refused.json()).toEqual({ error: 'A published audit cannot be deleted' });
    } finally { s.server.close(); }
  });

  it('hides a dismissed need until its audit changes, and drops the dismissal when the audit is deleted', async () => {
    const s = await signIn();
    try {
      const project = await registerProject(s);
      let hold = { status: 'held', holdReason: 'Dollar budget reached', holdAction: 'raise_budget' };
      s.handlers['audit.list'] = () => ({ audits: [auditSummary({ repo: project.path, ...hold })] });
      s.handlers['audit.get'] = () => ({ ...examples.auditGet, ...hold });
      const needId = `audit-held:${auditId}`;
      const kinds = async (path: string) => (await (await s.get(path)).json() as { items: { id: string }[]; dismissed: { id: string }[] });
      expect((await kinds('/api/v1/needs')).items.map(item => item.id)).toContain(needId);

      expect((await s.send('POST', `/api/v1/needs/${encodeURIComponent(needId)}/dismissal`)).status).toBe(204);
      const hidden = await kinds('/api/v1/needs');
      expect(hidden.items.map(item => item.id)).not.toContain(needId);
      expect(hidden.dismissed.map(item => item.id)).toEqual([needId]);

      hold = { status: 'held', holdReason: 'Dollar budget reached again', holdAction: 'raise_budget' };
      expect((await kinds('/api/v1/needs')).items.map(item => item.id)).toContain(needId);

      expect((await s.send('DELETE', `/api/v1/needs/${encodeURIComponent(needId)}/dismissal`)).status).toBe(204);
      expect((await s.send('POST', `/api/v1/needs/${encodeURIComponent('setup:runner')}/dismissal`)).status).toBe(400);
      await s.send('POST', `/api/v1/needs/${encodeURIComponent(needId)}/dismissal`);
      expect(s.server.service.get('dismissal', needId)).toBeDefined();
      s.handlers['audit.delete'] = () => null;
      expect((await s.send('DELETE', `/api/v1/audits/${auditId}`)).status).toBe(204);
      expect(s.server.service.get('dismissal', needId)).toBeUndefined();
    } finally { s.server.close(); }
  });

  it('renames a project and keeps its place in the list', async () => {
    const s = await signIn();
    try {
      const project = await registerProject(s);
      const renamed = await s.send('PATCH', `/api/v1/projects/${project.id}`, { name: '  Waiting Queue  ' });
      expect(renamed.status).toBe(200);
      expect(await renamed.json()).toEqual(expect.objectContaining({ id: project.id, name: 'Waiting Queue' }));
      expect((await s.send('PATCH', `/api/v1/projects/${project.id}`, { name: '   ' })).status).toBe(400);
      expect((await s.send('PATCH', '/api/v1/projects/missing', { name: 'Other' })).status).toBe(404);
    } finally { s.server.close(); }
  });

  it('serves the exported report page, and answers 404 for an audit with none', async () => {
    const s = await signIn();
    const page = join(temp(), 'report.html');
    writeFileSync(page, '<h1>Report</h1>');
    try {
      s.handlers['audit.get'] = () => ({ ...examples.auditGet, report: { digest, state: 'published', htmlPath: page } });
      const served = await s.get(`/api/v1/audits/${auditId}/report.html`);
      expect(served.status).toBe(200);
      expect(served.headers.get('content-type')).toContain('text/html');
      expect(served.headers.get('content-security-policy')).toContain("default-src 'self'");
      expect(served.headers.get('x-content-type-options')).toBe('nosniff');
      expect(await served.text()).toBe('<h1>Report</h1>');
      expect((await s.server.app.request(`/api/v1/audits/${auditId}/report.html`, { headers: { host: HOST } })).status).toBe(401);
      expect((await s.send('POST', `/api/v1/audits/${auditId}/reveal`)).status).toBe(204);
      expect(s.reveal).toHaveBeenCalledWith(page);

      s.handlers['audit.get'] = () => examples.auditGet;
      expect((await s.get(`/api/v1/audits/${auditId}/report.html`)).status).toBe(404);
      expect((await s.send('POST', `/api/v1/audits/${auditId}/reveal`)).status).toBe(404);
    } finally { s.server.close(); }
  });
});

// A Mac whose runner and images change as Duke's operations complete. A failing operation fails with the text in mac.failure.
function prepareMac(s: Session) {
  const mac: { runner: 'stopped' | 'running'; lean: boolean; z3: boolean; failure?: string } = { runner: 'stopped', lean: false, z3: false };
  const receipts = new Map<string, Record<string, unknown>>();
  const finish = (kind: string, operationId: string, result: unknown) => {
    receipts.set(operationId, mac.failure ? { operationId, kind, status: 'failed', error: mac.failure } : { operationId, kind, status: 'completed', result });
    return { operationId };
  };
  const imageResult = (template: string) => ({ imageId, version: template === 'lean' ? '4.35.0' : '5.5.0', archiveSha256: 'b'.repeat(64), dockerfileSha256: 'c'.repeat(64) });
  s.handlers['system.status'] = () => ({
    core: pin, runner: mac.runner === 'running' ? runner : stoppedRunner, apiKey: { set: true, last4: 'abcd' },
    claude: { ready: true, detail: 'Claude API key is set', models: [] },
    lean: mac.lean ? readyLean : { version: '4.35.0', imageId: null, next: 'build_lean_image' },
    z3: mac.z3 ? readyZ3 : { version: '5.5.0', imageId: null, next: 'build_z3_image' },
  });
  s.handlers['runner.start'] = params => { const started = finish('runner.start', params.operationId, runner); if (!mac.failure) mac.runner = 'running'; return started; };
  s.handlers['runner.image.build'] = params => {
    const started = finish('runner.image.build', params.operationId, imageResult(params.template));
    if (!mac.failure) { if (params.template === 'lean') mac.lean = true; else mac.z3 = true; }
    return started;
  };
  s.handlers['audit.run'] = params => finish('audit.run', params.operationId, undefined);
  s.handlers['operation.get'] = params => {
    const receipt = receipts.get(params.operationId);
    if (!receipt) throw new CoreError('No operation has that ID.', 'not_found');
    return receipt;
  };
  return mac;
}
const calls = (s: Session) => s.call.mock.calls.map(([method, params]) => (method === 'runner.image.build' ? `image:${(params as { template: string }).template}` : method));

describe('run preflight', () => {
  it('starts the runner and builds each missing image before audit.run, in that order', async () => {
    const s = await signIn();
    try {
      vi.useFakeTimers();
      prepareMac(s);
      expect((await s.send('POST', `/api/v1/audits/${auditId}/run`)).status).toBe(202);
      await tick(2000);
      expect(calls(s).filter(method => ['runner.start', 'image:lean', 'image:z3', 'audit.run'].includes(method))).toEqual(['runner.start', 'image:lean', 'image:z3', 'audit.run']);
      expect(s.call).toHaveBeenCalledWith('audit.run', { operationId: expect.any(String), auditId });
    } finally { s.server.close(); }
  });

  it('skips what is ready: a running runner with both images built goes straight to audit.run', async () => {
    const s = await signIn();
    try {
      vi.useFakeTimers();
      const mac = prepareMac(s);
      mac.runner = 'running'; mac.lean = true; mac.z3 = true;
      expect((await s.send('POST', `/api/v1/audits/${auditId}/run`)).status).toBe(202);
      await tick(2000);
      expect(calls(s).filter(method => method !== 'system.status' && method !== 'operation.get' && method !== 'audit.get')).toEqual(['audit.run']);
    } finally { s.server.close(); }
  });

  it('a failed step yields the one setup need with the operation\'s error and no audit.run; a later success clears it', async () => {
    const s = await signIn();
    vi.spyOn(console, 'error').mockImplementation(() => {});
    try {
      vi.useFakeTimers();
      const project = await registerProject(s);
      s.handlers['audit.list'] = () => ({ audits: [auditSummary({ repo: project.path, status: 'drafting_cas' })] });
      s.handlers['audit.get'] = () => ({ ...examples.auditGet, status: 'drafting_cas', holdReason: null, holdAction: 'none' });
      const mac = prepareMac(s);
      mac.failure = 'Colima is not installed.';
      expect((await s.send('POST', `/api/v1/audits/${auditId}/run`)).status).toBe(202);
      await tick(2000);
      expect(calls(s)).not.toContain('audit.run');
      const setup = async () => ((await (await s.get('/api/v1/needs')).json()) as { items: unknown[] }).items.filter(item => (item as { kind: string }).kind === 'setup');
      expect(await setup()).toEqual([{ id: 'setup:mac', kind: 'setup', title: 'This Mac Is Not Ready', detail: 'Colima is not installed.', action: 'Open Settings', href: '/settings' }]);
      // The failed run is released: the audit reads as interrupted, so it can be resumed.
      expect(await (await s.get(`/api/v1/audits/${auditId}`)).json()).toMatchObject({ status: 'interrupted', holdAction: 'resume' });

      mac.failure = undefined;
      expect((await s.send('POST', `/api/v1/audits/${auditId}/run`)).status).toBe(202);
      await tick(2000);
      expect(calls(s)).toContain('audit.run');
      expect(await setup()).toEqual([]);
    } finally { s.server.close(); }
  });

  it('a stopped runner or unbuilt images alone make no setup need', async () => {
    const s = await signIn();
    try {
      prepareMac(s);
      expect(((await (await s.get('/api/v1/needs')).json()) as { items: unknown[] }).items).toEqual([]);
      expect(calls(s)).not.toContain('runner.start');
    } finally { s.server.close(); }
  });

  it('a preparing audit names its step, is not an interrupted need, and refuses a second run', async () => {
    const s = await signIn();
    try {
      vi.useFakeTimers();
      const project = await registerProject(s);
      s.handlers['audit.list'] = () => ({ audits: [auditSummary({ repo: project.path, status: 'interrupted' })] });
      s.handlers['audit.get'] = () => ({ ...examples.auditGet, status: 'interrupted', holdReason: null, holdAction: 'resume' });
      prepareMac(s);
      // The runner never finishes starting, so the audit stays in its preparation.
      s.handlers['operation.get'] = params => ({ operationId: params.operationId, kind: 'runner.start', status: 'running' });
      expect((await s.send('POST', `/api/v1/audits/${auditId}/run`)).status).toBe(202);
      await tick(0);
      expect(await (await s.get(`/api/v1/audits/${auditId}`)).json()).toMatchObject({ status: 'interrupted', preparing: 'Starting the runner' });
      const listed = await (await s.get('/api/v1/audits')).json() as { audits: { status: string; preparing?: string }[] };
      expect(listed.audits[0]).toMatchObject({ status: 'interrupted', preparing: 'Starting the runner' });
      expect(((await (await s.get('/api/v1/needs')).json()) as { items: unknown[] }).items).toEqual([]);
      const second = await s.send('POST', `/api/v1/audits/${auditId}/run`);
      expect(second.status).toBe(409);
      expect(await second.json()).toEqual({ error: busy });
      // Hypertrial has no run to refuse the delete, so Duke refuses it while the audit is being prepared.
      const deleted = await s.send('DELETE', `/api/v1/audits/${auditId}`);
      expect(deleted.status).toBe(409);
      expect(s.call).not.toHaveBeenCalledWith('audit.delete', expect.anything());
    } finally { s.server.close(); }
  });

  it('attaches a runner start only to a runner operation: a busy image build is a failed preparation, not a started runner', async () => {
    const s = await signIn();
    vi.spyOn(console, 'error').mockImplementation(() => {});
    try {
      vi.useFakeTimers();
      prepareMac(s);
      // A Settings image build is in progress, so the runner start attaches to it.
      s.handlers['runner.start'] = () => { throw new CoreError('An operation is in progress.', 'conflict', 'settings-build'); };
      s.handlers['operation.get'] = params => ({ operationId: params.operationId, kind: 'runner.image.build', status: 'running' });
      expect((await s.send('POST', `/api/v1/audits/${auditId}/run`)).status).toBe(202);
      await tick(2000);
      expect(calls(s)).not.toContain('audit.run');
      expect(((await (await s.get('/api/v1/needs')).json()) as { items: { kind: string; detail: string }[] }).items).toContainEqual(expect.objectContaining({ kind: 'setup', detail: 'Hypertrial is busy with another operation. Try again when it finishes.' }));
    } finally { s.server.close(); }
  });

  it('gives up a preparation step that has run for 30 minutes, and releases the audit with a setup need', async () => {
    const s = await signIn();
    vi.spyOn(console, 'error').mockImplementation(() => {});
    try {
      vi.useFakeTimers();
      prepareMac(s);
      s.handlers['operation.get'] = params => ({ operationId: params.operationId, kind: 'runner.start', status: 'running' });
      expect((await s.send('POST', `/api/v1/audits/${auditId}/run`)).status).toBe(202);
      await tick(31 * 60 * 1000);
      expect(calls(s)).not.toContain('audit.run');
      expect(((await (await s.get('/api/v1/needs')).json()) as { items: { kind: string; detail: string }[] }).items.filter(item => item.kind === 'setup').map(item => item.detail)).toEqual(['The runner did not start. It took longer than 30 minutes.']);
    } finally { s.server.close(); }
  });

  it('keeps a refused run as the audit\'s run error until a run starts', async () => {
    const s = await signIn();
    vi.spyOn(console, 'error').mockImplementation(() => {});
    try {
      vi.useFakeTimers();
      const project = await registerProject(s);
      s.handlers['audit.list'] = () => ({ audits: [auditSummary({ repo: project.path, status: 'interrupted' })] });
      s.handlers['audit.get'] = () => ({ ...examples.auditGet, status: 'interrupted', holdReason: null, holdAction: 'resume' });
      const mac = prepareMac(s);
      mac.runner = 'running'; mac.lean = true; mac.z3 = true;
      s.handlers['audit.run'] = () => { throw new CoreError('The budget is used up.', 'invalid_request'); };
      expect((await s.send('POST', `/api/v1/audits/${auditId}/run`)).status).toBe(202);
      await tick(2000);
      expect(await (await s.get(`/api/v1/audits/${auditId}`)).json()).toMatchObject({ status: 'interrupted', runError: 'The budget is used up.' });
      expect((await (await s.get('/api/v1/audits')).json() as { audits: { runError?: string }[] }).audits[0].runError).toBe('The budget is used up.');
      expect(((await (await s.get('/api/v1/needs')).json()) as { items: { kind: string; detail: string }[] }).items).toContainEqual(expect.objectContaining({ kind: 'audit-interrupted', detail: 'The budget is used up.' }));

      s.handlers['audit.run'] = params => ({ operationId: params.operationId });
      expect((await s.send('POST', `/api/v1/audits/${auditId}/run`)).status).toBe(202);
      await tick(2000);
      expect(await (await s.get(`/api/v1/audits/${auditId}`)).json()).not.toHaveProperty('runError');
    } finally { s.server.close(); }
  });

  it('reads an audit whose run Duke gave up following as interrupted at the stage it stopped, so it can be resumed or deleted', async () => {
    const s = await signIn();
    try {
      vi.useFakeTimers();
      s.handlers['audit.get'] = () => ({ ...examples.auditGet, status: 'deriving_fas', holdReason: null, holdAction: 'none' });
      s.handlers['audit.run'] = params => ({ operationId: params.operationId });
      s.handlers['operation.get'] = () => { throw new Error('Hypertrial restarted.'); };
      s.handlers['audit.delete'] = () => null;
      expect((await s.send('POST', `/api/v1/audits/${auditId}/run`)).status).toBe(202);
      // Every read fails, so Duke stops following after its retries.
      await tick(10 * 60 * 1000);
      expect(await (await s.get(`/api/v1/audits/${auditId}`)).json()).toMatchObject({ status: 'interrupted', holdAction: 'resume', meter: { resumeFrom: 'deriving_fas' } });
      expect((await s.send('DELETE', `/api/v1/audits/${auditId}`)).status).toBe(204);
    } finally { s.server.close(); }
  });
});
