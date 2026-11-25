import { afterEach, describe, expect, it, vi } from 'vitest';
import { chmodSync, existsSync, linkSync, mkdtempSync, renameSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { spawn } from 'node:child_process';
import { createServer } from 'node:http';
import { once } from 'node:events';
import { createApp } from '../src/index';
import { CodexClient } from '../src/codex';

const dirs: string[] = [];
afterEach(() => {
  vi.restoreAllMocks();
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});
function setup(mentatSessionFile?: string) {
  const dataDir = mkdtempSync(join(tmpdir(), 'cockpit-monitor-')); dirs.push(dataDir);
  vi.spyOn(CodexClient, 'inspect').mockResolvedValue({ models: [], authenticated: false, sandboxSupported: false, version: 'test', detail: 'unavailable' });
  const server = createApp({ dataDir, origin: 'http://127.0.0.1:4310', host: '127.0.0.1:4310', mentatBin: '/missing/mentat', mentatSessionFile, launchToken: 'test-launch-token' });
  const req = (path: string, init: RequestInit = {}) => server.app.request(path, { ...init, headers: { host: '127.0.0.1:4310', ...init.headers } });
  return { server, req };
}
async function login(req: ReturnType<typeof setup>['req']) {
  const response = await req('/api/v1/session', { method: 'POST', headers: { origin: 'http://127.0.0.1:4310', 'content-type': 'application/json' }, body: JSON.stringify({ token: 'test-launch-token' }) });
  expect(response.status).toBe(200);
  return response.headers.get('set-cookie')!.split(';')[0];
}

describe('Mentat session monitoring API', () => {
  it('requires authentication for session and resource reads and reports an unconfigured monitor', async () => {
    const { server, req } = setup();
    try {
      for (const path of ['/api/v1/mentat-session', '/api/v1/mentat-session/jobs?snapshot=x&offset=0']) {
        expect((await req(path)).status).toBe(401);
      }
      const cookie = await login(req);
      const response = await req('/api/v1/mentat-session', { headers: { cookie } });
      expect(response.status).toBe(200);
      expect(response.headers.get('cache-control')).toBe('no-store');
      expect(await response.json()).toMatchObject({ status: 'not-configured', detail: expect.any(String) });
      const state = await (await req('/api/v1/state', { headers: { cookie } })).json() as { mentatSessionMonitoring?: boolean };
      expect(state.mentatSessionMonitoring).not.toBe(true);
    } finally { server.close(); }
  });
  it('fails closed for missing, non-private, linked, and indirect connection files', async () => {
    const parent = mkdtempSync(join('/private/tmp', 'cockpit-rendezvous-')); dirs.push(parent);
    const privateDir = join(parent, 'private');
    const { mkdirSync } = await import('node:fs');
    mkdirSync(privateDir, { mode: 0o700 });
    const file = join(privateDir, 'connection.json');
    writeFileSync(file, JSON.stringify({ api_version: 1, base_url: 'http://127.0.0.1:1', capability: 'PRIVATE_CAPABILITY_SENTINEL', server_id: 'server', session_id: 'session' }), { mode: 0o600 });
    const hardlink = join(privateDir, 'hardlink'); linkSync(file, hardlink);
    const symlink = join(privateDir, 'symlink'); symlinkSync(file, symlink);
    const aliasDir = join(parent, 'alias'); symlinkSync(privateDir, aliasDir);
    for (const path of [join(privateDir, 'missing'), file, hardlink, symlink, join(aliasDir, 'connection.json')]) {
      const { server, req } = setup(path);
      try {
        const cookie = await login(req);
        const response = await req('/api/v1/mentat-session', { headers: { cookie } });
        const result = await response.text();
        expect(response.status).toBe(200);
        expect(JSON.parse(result)).toMatchObject({ status: 'unavailable', detail: expect.any(String) });
        expect(result).not.toContain('PRIVATE_CAPABILITY_SENTINEL');
        expect(result).not.toContain(parent);
      } finally { server.close(); }
    }
    rmSync(hardlink);
    chmodSync(file, 0o644);
    const { server, req } = setup(file);
    try {
      const cookie = await login(req);
      expect(await (await req('/api/v1/mentat-session', { headers: { cookie } })).json()).toMatchObject({ status: 'unavailable' });
    } finally { server.close(); }
  });

  it('rejects malformed credentials and nonlocal endpoints before making a request', async () => {
    let requests = 0;
    const upstream = createServer((_req, res) => { requests++; res.end('{}'); });
    upstream.listen(0, '127.0.0.1'); await once(upstream, 'listening');
    const address = upstream.address(); if (!address || typeof address === 'string') throw new Error('missing address');
    const root = mkdtempSync(join('/private/tmp', 'cockpit-bad-rendezvous-')); dirs.push(root);
    const file = join(root, 'connection.json');
    const good = { api_version: 1, base_url: `http://127.0.0.1:${address.port}`, capability: 'A'.repeat(43), server_id: 'server', session_id: 'session' };
    const cases = [
      { ...good, capability: 'short' },
      { ...good, capability: 'A'.repeat(42) + '\n' },
      { ...good, base_url: `http://localhost:${address.port}` },
      { ...good, base_url: `http://127.0.0.1:${address.port}/redirect` },
      { ...good, base_url: `http://user@127.0.0.1:${address.port}` },
    ];
    const { server, req } = setup(file);
    try {
      const cookie = await login(req);
      for (const value of cases) {
        writeFileSync(file, JSON.stringify(value), { mode: 0o600 });
        const response = await req('/api/v1/mentat-session', { headers: { cookie } });
        expect(await response.json()).toMatchObject({ status: 'unavailable' });
      }
      expect(requests).toBe(0);
    } finally { server.close(); await new Promise<void>(resolve => upstream.close(() => resolve())); }
  });

  it('does not follow redirects or expose malformed and oversized upstream responses', async () => {
    let requests = 0; let mode = 'redirect';
    const upstream = createServer((_req, res) => {
      requests++;
      if (mode === 'redirect') { res.writeHead(302, { location: '/redirect-target' }); res.end('{}'); }
      else if (mode === 'malformed') res.end('{');
      else res.end('x'.repeat(262145));
    });
    upstream.listen(0, '127.0.0.1'); await once(upstream, 'listening');
    const address = upstream.address(); if (!address || typeof address === 'string') throw new Error('missing address');
    const root = mkdtempSync(join('/private/tmp', 'cockpit-bad-response-')); dirs.push(root);
    const file = join(root, 'connection.json');
    writeFileSync(file, JSON.stringify({ api_version: 1, base_url: `http://127.0.0.1:${address.port}`, capability: 'A'.repeat(43), server_id: 'server', session_id: 'session' }), { mode: 0o600 });
    const { server, req } = setup(file);
    try {
      const cookie = await login(req);
      for (mode of ['redirect', 'malformed', 'oversized']) {
        const response = await req('/api/v1/mentat-session', { headers: { cookie } });
        expect(await response.json()).toMatchObject({ status: 'unavailable' });
      }
      expect(requests).toBe(3);
    } finally { server.close(); await new Promise<void>(resolve => upstream.close(() => resolve())); }
  });

  it('resets expired snapshots without forwarding and reacquires after a server restart', async () => {
    let clock = Date.now();
    vi.spyOn(Date, 'now').mockImplementation(() => clock);
    const root = mkdtempSync(join('/private/tmp', 'cockpit-generation-')); dirs.push(root);
    const file = join(root, 'connection.json');
    async function startGeneration(id: string) {
      const requests: string[] = [];
      const upstream = createServer((req, res) => {
        requests.push(req.url!);
        const common = { api_version: 1, server_id: id, store_id: 'store', session_id: 'session' };
        const value = req.url === '/v1/snapshot'
          ? { ...common, snapshot_id: `snapshot-${id}`, observed_at: clock / 1000, expires_at: clock / 1000 + 30, session: { id: 'session', status: 'paused', head: 'revision', base: 'base', controller: { availability: 'unavailable' } }, freshness: { status: 'unknown' }, counts: { jobs: 1, findings: 0, evidence: 0 } }
          : { ...common, snapshot_id: `snapshot-${id}`, resource: 'jobs', offset: 0, total: 1, next_offset: null, items: [{ id: `job-${id}`, status: 'queued', freshness: 'unknown', unavailable_fields: [] }] };
        res.writeHead(200, { 'content-type': 'application/json' }); res.end(JSON.stringify(value));
      });
      upstream.listen(0, '127.0.0.1'); await once(upstream, 'listening');
      const address = upstream.address(); if (!address || typeof address === 'string') throw new Error('missing address');
      return { upstream, requests, connection: { api_version: 1, base_url: `http://127.0.0.1:${address.port}`, capability: (id === 'first' ? 'A' : 'B').repeat(43), server_id: id, session_id: 'session' } };
    }
    const first = await startGeneration('first');
    const second = await startGeneration('second');
    const publish = (connection: object) => {
      const replacement = join(root, 'replacement');
      writeFileSync(replacement, JSON.stringify(connection), { mode: 0o600 });
      renameSync(replacement, file);
    };
    publish(first.connection);
    const { server, req } = setup(file);
    const close = (upstream: typeof first.upstream) => new Promise<void>(resolve => upstream.close(() => resolve()));
    try {
      const cookie = await login(req);
      const summary = () => req('/api/v1/mentat-session', { headers: { cookie } });
      const page = (id: string) => req(`/api/v1/mentat-session/jobs?snapshot=${id}&offset=0`, { headers: { cookie } });
      expect(await (await summary()).json()).toMatchObject({ status: 'available', snapshotId: 'snapshot-first' });
      expect(await (await page('snapshot-first')).json()).toMatchObject({ items: [{ id: 'job-first' }] });
      clock += 30001;
      const countBeforeExpiry = first.requests.length;
      const expired = await page('snapshot-first');
      expect(expired.status).toBe(409);
      expect(await expired.json()).toEqual({ error: 'Mentat snapshot expired or changed. Refresh the session.' });
      expect(first.requests).toHaveLength(countBeforeExpiry);
      expect(await (await summary()).json()).toMatchObject({ status: 'available', snapshotId: 'snapshot-first' });
      await close(first.upstream);
      publish(second.connection);
      const replaced = await page('snapshot-first');
      expect(replaced.status).toBe(409);
      expect(await replaced.json()).toEqual({ error: 'Mentat snapshot expired or changed. Refresh the session.' });
      expect(second.requests).toEqual([]);
      expect(await (await summary()).json()).toMatchObject({ status: 'available', snapshotId: 'snapshot-second', serverId: 'second' });
      expect(await (await page('snapshot-second')).json()).toMatchObject({ snapshotId: 'snapshot-second', items: [{ id: 'job-second' }] });
      expect(second.requests).toEqual(['/v1/snapshot', '/v1/snapshots/snapshot-second/jobs?offset=0&limit=25']);
    } finally {
      server.close();
      if (first.upstream.listening) await close(first.upstream);
      await close(second.upstream);
    }
  });

  it('signals that source-proof qualification details are omitted without exposing them', async () => {
    const root = mkdtempSync(join('/private/tmp', 'cockpit-proof-')); dirs.push(root);
    const file = join(root, 'connection.json');
    const upstream = createServer((req, res) => {
      const common = { api_version: 1, server_id: 'server', store_id: 'store', session_id: 'session' };
      const value = req.url === '/v1/snapshot'
        ? { ...common, snapshot_id: 'snapshot', observed_at: Date.now() / 1000, expires_at: Date.now() / 1000 + 30, session: { id: 'session', status: 'paused', head: 'revision', base: 'base', controller: { availability: 'unavailable' } }, freshness: { status: 'current' }, counts: { jobs: 0, findings: 0, evidence: 1 } }
        : { ...common, snapshot_id: 'snapshot', resource: 'evidence', offset: 0, total: 1, next_offset: null, items: [{ id: 'proof', method: 'source-proof', status: 'proved', freshness: 'current', unavailable_fields: ['summary'], contract: { inputs: { x: 'int' }, requires: 'true', ensures: 'x >= 0' }, source_identity: { path: 'private-source.py', function: 'clamp', revision: 'revision', blob_oid: 'blob', source_sha256: 'hash' }, assumptions: ['private assumption'], precondition: 'sat', violation: 'unsat', frontend_sha256: 'frontend', contract_sha256: 'contract', solver_version: 'solver', solver_binding_sha256: 'binding', solver_library_sha256: 'library', python_version: 'python', python_implementation: 'implementation' }] };
      res.writeHead(200, { 'content-type': 'application/json' }); res.end(JSON.stringify(value));
    });
    upstream.listen(0, '127.0.0.1'); await once(upstream, 'listening');
    const address = upstream.address(); if (!address || typeof address === 'string') throw new Error('missing address');
    writeFileSync(file, JSON.stringify({ api_version: 1, base_url: `http://127.0.0.1:${address.port}`, capability: 'A'.repeat(43), server_id: 'server', session_id: 'session' }), { mode: 0o600 });
    const { server, req } = setup(file);
    try {
      const cookie = await login(req);
      expect(await (await req('/api/v1/mentat-session', { headers: { cookie } })).json()).toMatchObject({ status: 'available', snapshotId: 'snapshot' });
      const response = await req('/api/v1/mentat-session/evidence?snapshot=snapshot&offset=0', { headers: { cookie } });
      expect(response.status).toBe(200);
      const page = await response.json() as { items: unknown[] };
      expect(page.items).toEqual([{ id: 'proof', method: 'source-proof', status: 'proved', freshness: 'current', unavailableFields: expect.arrayContaining(['summary', 'proof qualification details']) }]);
    } finally { server.close(); await new Promise<void>(resolve => upstream.close(() => resolve())); }
  });

  const python = '/Volumes/Mac SSD/hypertrial/mentat-cockpit-qualification/dist/mentat-qualification/d7931bfa425163f78f3541dedb9430318799251d/venv/bin/python';
  it.skipIf(!existsSync(python))('pages a real saved-session adapter and resets after eviction', async () => {
    const root = mkdtempSync(join('/private/tmp', 'cockpit-real-monitor-')); dirs.push(root);
    const file = join(root, 'private', 'connection.json');
    const fixture = `
import pathlib, subprocess, sys, time
from mentat.autonomy_state import Store
from mentat.autonomy_projection import project
from mentat.autonomy_integration import create_adapter
root = pathlib.Path(sys.argv[1]); repo = root / 'repo'; repo.mkdir()
def git(*args): return subprocess.check_output(['git', '-C', str(repo), *args], text=True).strip()
git('init', '-q'); git('config', 'user.name', 'Test'); git('config', 'user.email', 'test@example.com')
(repo / 'source').write_text('fixture'); git('add', '.'); git('commit', '-qm', 'initial')
head = git('rev-parse', 'HEAD'); store = Store(root / 'state.sqlite')
session = store.new_session(str(repo), head, head, {}, 1, 1000)
store.put_record(session, 'claim', {'id': 'claim', 'statement': 'public', 'prompt': 'PRIVATE_PROMPT_SENTINEL'})
for i in range(26): store.enqueue_job(session, 'scl', 'explorer', str(i), str(i), {'prompt': 'PRIVATE_JOB_SENTINEL'})
private = root / 'private'; private.mkdir(mode=0o700)
adapter = create_adapter(store=store, repo=repo, session_id=lambda: session, project=lambda raw, timeout: project(raw, store_path=store.path, timeout=timeout), connection_file=private / 'connection.json')
adapter.start()
try:
    while True: time.sleep(1)
finally: adapter.close()
`;
    const child = spawn(python, ['-c', fixture, root], { stdio: ['ignore', 'ignore', 'pipe'] });
    let stderr = ''; child.stderr.on('data', chunk => { stderr += chunk; });
    try {
      await vi.waitFor(() => { expect(child.exitCode, stderr).toBeNull(); expect(existsSync(file), stderr).toBe(true); }, { timeout: 10000, interval: 50 });
      const { server, req } = setup(file);
      try {
        const cookie = await login(req);
        const state = await (await req('/api/v1/state', { headers: { cookie } })).json() as { mentatSessionMonitoring?: boolean };
        expect(state.mentatSessionMonitoring).toBe(true);
        const response = await req('/api/v1/mentat-session', { headers: { cookie } });
        const raw = await response.text();
        expect(response.status).toBe(200);
        expect(raw).not.toContain('PRIVATE_'); expect(raw).not.toContain(root);
        const snapshot = JSON.parse(raw);
        expect(snapshot).toMatchObject({ status: 'available', snapshotId: expect.any(String), controller: 'unavailable', counts: { jobs: 26 } });
        const page = async (offset: number, snapshotId = snapshot.snapshotId) => req(`/api/v1/mentat-session/jobs?snapshot=${encodeURIComponent(snapshotId)}&offset=${offset}`, { headers: { cookie } });
        for (const invalid of ['-1', '01', '1.5', '9007199254740992']) expect((await req(`/api/v1/mentat-session/jobs?snapshot=${snapshot.snapshotId}&offset=${invalid}`, { headers: { cookie } })).status).toBe(400);
        expect((await req(`/api/v1/mentat-session/claims?snapshot=${snapshot.snapshotId}&offset=0`, { headers: { cookie } })).status).toBe(400);
        const first = await (await page(0)).json() as any;
        const second = await (await page(25)).json() as any;
        expect(first).toMatchObject({ snapshotId: snapshot.snapshotId, resource: 'jobs', offset: 0, total: 26, nextOffset: 25 });
        expect(first.items).toHaveLength(25);
        expect(second).toMatchObject({ snapshotId: snapshot.snapshotId, resource: 'jobs', offset: 25, total: 26, nextOffset: null });
        expect(second.items).toHaveLength(1);
        expect(new Set([...first.items, ...second.items].map((item: any) => item.id)).size).toBe(26);
        expect(JSON.stringify([first, second])).not.toContain('PRIVATE_');
        await new Promise(resolve => setTimeout(resolve, 600));
        expect((await req('/api/v1/mentat-session', { headers: { cookie } })).status).toBe(200);
        await new Promise(resolve => setTimeout(resolve, 600));
        expect((await req('/api/v1/mentat-session', { headers: { cookie } })).status).toBe(200);
        const expired = await page(25);
        expect(expired.status).toBe(409);
        expect(await expired.json()).toEqual({ error: 'Mentat snapshot expired or changed. Refresh the session.' });
      } finally { server.close(); }
    } finally {
      child.kill('SIGTERM');
      await new Promise<void>(resolve => child.exitCode !== null || child.signalCode !== null ? resolve() : child.once('exit', () => resolve()));
    }
  }, 30000);

});
