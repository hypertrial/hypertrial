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
const runner = { state: 'stopped', mounts: 'unshared', versions: {}, detail: 'The runner is stopped.', next: 'start_runner' };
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
  const server = createApp({ dataDir: temp(), origin: ORIGIN, host: HOST, coreBin: '/missing/hypertrial' });
  const handlers: Record<string, Handler> = {
    initialize: () => ({ protocol: 3, instanceId: 'test', core: pin }),
    'system.status': () => ({ core: pin, runner, apiKey: { set: false, last4: null }, claude: { ready: false, detail: 'No Claude sign-in or API key: run ant auth login, or add an API key in Settings', models: [] }, lean: { version: '4.35.0', imageId: null, next: 'build_lean_image' }, z3: { version: '5.5.0', imageId: null, next: 'build_z3_image' } }),
    'audit.list': () => ({ audits: [] }),
    'audit.get': () => examples.auditGet,
  };
  const call = vi.spyOn(server.service.bridge, 'call').mockImplementation(async (method: string, params: Record<string, any> = {}) => {
    const handler = handlers[method];
    if (!handler) throw new Error(`Unexpected ${method}`);
    return handler(params);
  });
  const req = (path: string, init: RequestInit & { headers?: Record<string, string> } = {}) => server.app.request(path, { ...init, headers: { host: HOST, ...init.headers } });
  return { server, call, handlers, req };
}

// A signed-in session: send adds the cookie, the same-origin header and the CSRF token to a mutation.
async function signIn() {
  const { server, call, handlers, req } = setup();
  const launch = await req('/api/v1/launch', { method: 'POST', headers: { origin: ORIGIN, 'content-type': 'application/json' }, body: JSON.stringify({ nonce: server.sessions.issueNonce() }) });
  const cookie = launch.headers.get('set-cookie')!.split(';')[0];
  const csrf = (await launch.json() as { csrfToken: string }).csrfToken;
  const send = (method: string, path: string, body?: unknown, headers: Record<string, string> = {}) => req(path, { method, headers: { cookie, origin: ORIGIN, 'x-csrf-token': csrf, 'content-type': 'application/json', ...headers }, body: body === undefined ? undefined : JSON.stringify(body) });
  const get = (path: string) => req(path, { headers: { cookie } });
  return { server, call, handlers, send, get, cookie, csrf };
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
      expect(defaultAuditBudget).toEqual({ dollars: 10, wallClockSeconds: 7200, sclRounds: 10, ivlRounds: 30 });
      s.handlers['audit.create'] = () => auditSummary({ repo: project.path });
      const created = await s.send('POST', `/api/v1/projects/${project.id}/audits`, { revision, scope: { paths: ['src'], note: 'queue' }, model: 'claude-haiku-5-5' });
      expect(created.status).toBe(201);
      expect(s.call).toHaveBeenLastCalledWith('audit.create', { repo: project.path, revision, scope: { paths: ['src'], note: 'queue' }, model: 'claude-haiku-5-5', budget: defaultAuditBudget });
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
      s.handlers['audit.run'] = () => { throw new CoreError('Audit run run-1 is in progress; attach to it with operation.get', 'conflict', 'run-1'); };
      const refused = await s.send('POST', `/api/v1/audits/${auditId}/run`);
      expect(refused.status).toBe(409);
      expect(await refused.json()).toEqual({ error: busy });
      let receipt = 'running';
      s.handlers['operation.get'] = params => ({ operationId: params.operationId, kind: 'audit.run', status: receipt });
      await tick(0);
      expect((await s.send('POST', `/api/v1/audits/${auditId}/run`)).status).toBe(409);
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
      expect((await s.send('POST', `/api/v1/audits/${auditId}/run`)).status).toBe(500);
      expect((await s.send('POST', `/api/v1/audits/${auditId}/run`)).status).toBe(409);
      s.handlers['operation.get'] = () => { throw new CoreError('No operation has that ID.', 'not_found'); };
      await tick(0);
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
      const edit = { op: 'update_claim', claim: { id: 'c1', parent: null, text: 'Queue entries are ordered by arrival.', kind: 'observation', sources: [], acceptance: [], dependsOn: [], assumptions: [] } };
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
      expect(disconnected.items).toContainEqual(expect.objectContaining({ id: 'setup:core', kind: 'setup' }));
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
      s.handlers['audit.create'] = params => ({ ...examples.auditCreated, prior: params.priorAuditId });
      const created = await s.send('POST', `/api/v1/projects/${project.id}/audits`, { revision, scope: { paths: [], note: '' }, model: 'claude-haiku-5-5', priorAuditId: 'audit-1a2b3c4d5e6f7081' });
      expect(created.status).toBe(201);
      expect(s.call).toHaveBeenCalledWith('audit.create', expect.objectContaining({ priorAuditId: 'audit-1a2b3c4d5e6f7081' }));
    } finally { s.server.close(); }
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
});
